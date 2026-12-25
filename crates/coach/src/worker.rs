//! The coach's background worker: finds finished games worth analysing, queues them, and analyses them one at a time.
//!
//! Safe to run twice, to stop at any moment and to restart: a job is claimed with a lease, progress is checkpointed, results
//! are written by replacing (never by adding to) what was there, and a job that keeps failing is given up on instead of being
//! retried for ever.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use chess_core::START_FEN;
use chrono::NaiveDateTime;

use crate::analysis::{AnalyseError, PlyEval, Progress, analyse};
use crate::classify::{CLASSIFIER_VERSION, Classified, classify};
use crate::counters;
use crate::job::{
    ANALYSE_GAME, ANALYSIS_VERSION, MAX_ATTEMPTS, dedupe_key, priority_for, retry_delay,
};
use crate::ports::{
    AnalysisRecord, Classification, CoachStore, DONE, Discovery, EvalError, EvalSource, Job,
    NewJob, SKIPPED, StoreResult,
};
use crate::style;
use crate::summary::summarise;

#[derive(Debug, Clone)]
pub struct WorkerConfig {
    /// How deep the engine looks at each position.
    pub depth: u32,
    /// Games that ended longer ago than this are not analysed.
    pub window_days: i64,
    /// The same for a game a person imported.
    pub import_window_days: i64,
    pub min_plies: u32,
    /// A game against the computer counts as finished after this many idle minutes.
    pub idle_minutes: i64,
    /// How many new games are queued per look.
    pub discover_batch: u32,
    /// No new games are queued while this many are already waiting (the queue is long enough).
    pub max_backlog: u32,
    /// How long a worker owns a job without a sign of life before another may take it.
    pub lease_seconds: i64,
    /// How often to look for new games.
    pub discover_every: Duration,
    /// How long to sleep when there is nothing to do.
    pub idle_pause: Duration,
}

impl Default for WorkerConfig {
    fn default() -> Self {
        WorkerConfig {
            depth: 12,
            window_days: 30,
            import_window_days: 90,
            min_plies: 8,
            idle_minutes: 30,
            discover_batch: 50,
            max_backlog: 500,
            lease_seconds: 300,
            discover_every: Duration::from_secs(60),
            idle_pause: Duration::from_secs(5),
        }
    }
}

/// What one turn of the worker did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunOutcome {
    /// Nothing was due.
    Idle,
    Analysed {
        kind: String,
        id: String,
    },
    /// The game was not analysed, and never will be (too short, unreadable, gone).
    Skipped(String),
    /// Put back to try again later. `engine_down` says the engine is the reason, so the worker should pause.
    Retrying {
        reason: String,
        engine_down: bool,
    },
    /// Given up on after too many attempts.
    Dead(String),
    /// Another worker took the job over; nothing was written.
    Lost,
}

pub struct Worker {
    id: String,
    store: Arc<dyn CoachStore>,
    source: Arc<dyn EvalSource>,
    config: WorkerConfig,
    clock: Arc<dyn Fn() -> NaiveDateTime + Send + Sync>,
}

impl Worker {
    pub fn new(
        id: impl Into<String>,
        store: Arc<dyn CoachStore>,
        source: Arc<dyn EvalSource>,
        config: WorkerConfig,
    ) -> Worker {
        Worker {
            id: id.into(),
            store,
            source,
            config,
            clock: Arc::new(|| chrono::Utc::now().naive_utc()),
        }
    }

    /// Replaces the clock (for tests).
    pub fn with_clock(mut self, clock: Arc<dyn Fn() -> NaiveDateTime + Send + Sync>) -> Worker {
        self.clock = clock;
        self
    }

    pub fn config(&self) -> &WorkerConfig {
        &self.config
    }

    fn discovery(&self, now: NaiveDateTime) -> Discovery {
        Discovery {
            now,
            window_days: self.config.window_days,
            import_window_days: self.config.import_window_days,
            min_plies: self.config.min_plies,
            idle_minutes: self.config.idle_minutes,
            version: ANALYSIS_VERSION,
        }
    }

    /// Queues the finished games that are worth analysing and have not been queued. Returns how many were queued.
    pub async fn discover(&self) -> StoreResult<u32> {
        let now = (self.clock)();
        let stats = self.store.queue_stats(now).await?;
        if stats.waiting + stats.retrying >= self.config.max_backlog {
            logbook::job!(
                debug,
                "coach",
                "not looking for new games: {} are already waiting",
                stats.waiting + stats.retrying
            );
            return Ok(0);
        }
        let found = self
            .store
            .discover(&self.discovery(now), self.config.discover_batch)
            .await?;
        let mut queued = 0;
        for game in found {
            let job = NewJob {
                kind: ANALYSE_GAME.into(),
                dedupe_key: dedupe_key(ANALYSE_GAME, &game.kind, &game.id, ANALYSIS_VERSION),
                source_kind: game.kind,
                source_id: game.id,
                priority: priority_for(now - game.finished_at),
                run_after: now,
                now,
            };
            if self.store.enqueue(&job).await? {
                queued += 1;
            }
        }
        if queued > 0 {
            logbook::job!(info, "coach", "queued {queued} finished games for analysis");
        }
        Ok(queued)
    }

    /// Finds the findings of one analysed game from its stored evaluations and saves them.
    async fn classify_one(&self, record: &AnalysisRecord) -> StoreResult<()> {
        let Some(game) = self
            .store
            .load_source(&record.source_kind, &record.source_id)
            .await?
        else {
            return Ok(());
        };
        let classified = match classify(
            &game.start_fen,
            &game.moves,
            &record.evals,
            (record.white.as_deref(), record.black.as_deref()),
        ) {
            Ok(c) => c,
            Err(e) => {
                logbook::job!(
                    warn,
                    "coach",
                    "{} {} cannot be classified: {e}",
                    record.source_kind,
                    record.source_id
                );
                // Recorded as classified with nothing, so it is not tried again until the rules change.
                Classified::default()
            }
        };
        // The same evaluations that just classified the game; if they could not be read, there is nothing to count either.
        let counters = counters::count(
            &game.start_fen,
            &game.moves,
            &record.evals,
            (record.white.as_deref(), record.black.as_deref()),
            game.opponent,
        )
        .unwrap_or_default();
        let styles = style::of_game(
            &game.start_fen,
            &game.moves,
            &record.evals,
            (record.white.as_deref(), record.black.as_deref()),
            &style::Context {
                opponent: game.opponent,
                played_on: record.played_at,
                result: game.result,
                summary: record.summary.as_ref(),
            },
        )
        .unwrap_or_default();
        self.store
            .save_classification(&Classification {
                source_kind: record.source_kind.clone(),
                source_id: record.source_id.clone(),
                version: record.version,
                classifier: CLASSIFIER_VERSION,
                played_at: record.played_at,
                classified_at: (self.clock)(),
                features: classified.features,
                opponent: game.opponent,
                findings: classified.findings,
                counters,
                styles,
            })
            .await
    }

    /// Classifies analysed games that have no findings from the current rules: games analysed before the classifier existed, and
    /// all of them after a rule changes. Pure computation on stored evaluations, so it is quick and does not wait for the engine.
    pub async fn classify_pending(&self) -> StoreResult<u32> {
        let pending = self
            .store
            .unclassified(
                ANALYSIS_VERSION,
                CLASSIFIER_VERSION,
                self.config.discover_batch,
            )
            .await?;
        let mut done = 0;
        for (kind, id) in pending {
            let Some(record) = self
                .store
                .load_analysis(&kind, &id, ANALYSIS_VERSION)
                .await?
            else {
                continue;
            };
            self.classify_one(&record).await?;
            done += 1;
        }
        if done > 0 {
            logbook::job!(
                info,
                "coach",
                "classified {done} analysed games with rules v{CLASSIFIER_VERSION}"
            );
        }
        Ok(done)
    }

    /// Takes the most important due job and does it.
    pub async fn run_one(&self) -> StoreResult<RunOutcome> {
        let now = (self.clock)();
        let Some(job) = self
            .store
            .claim_job(&self.id, now, self.config.lease_seconds)
            .await?
        else {
            return Ok(RunOutcome::Idle);
        };
        use tracing::Instrument;
        self.work(job)
            .instrument(logbook::scope(&logbook::new_id()))
            .await
    }

    async fn work(&self, job: Job) -> StoreResult<RunOutcome> {
        let started = std::time::Instant::now();
        let now = (self.clock)();
        if job.attempts > MAX_ATTEMPTS {
            let why = format!("given up on after {} attempts", job.attempts - 1);
            self.store.kill_job(job.id, &self.id, &why, now).await?;
            job_log(
                "warn",
                format!("{} {} {why}", job.source_kind, job.source_id),
                job.id,
                &self.id,
            );
            return Ok(RunOutcome::Dead(why));
        }
        let Some(game) = self
            .store
            .load_source(&job.source_kind, &job.source_id)
            .await?
        else {
            self.store.finish_job(job.id, &self.id, now).await?;
            return Ok(RunOutcome::Skipped("the game is gone".into()));
        };
        let skeleton = |status: &str, reason: Option<String>| AnalysisRecord {
            source_kind: game.kind.clone(),
            source_id: game.id.clone(),
            version: ANALYSIS_VERSION,
            status: status.into(),
            reason,
            depth: self.config.depth,
            engine: self.source.name(),
            plies: game.moves.len() as u32,
            white: game.white.clone(),
            black: game.black.clone(),
            played_at: game.played_at,
            evals: Vec::new(),
            summary: None,
            analysed_at: now,
        };
        if (game.moves.len() as u32) < self.config.min_plies {
            let why = format!("only {} moves", game.moves.len());
            self.store
                .save_analysis(&skeleton(SKIPPED, Some(why.clone())))
                .await?;
            self.store.finish_job(job.id, &self.id, now).await?;
            return Ok(RunOutcome::Skipped(why));
        }

        let have: Vec<PlyEval> = job
            .checkpoint
            .as_deref()
            .and_then(|c| serde_json::from_str(c).ok())
            .unwrap_or_default();
        let resumed = have.len();
        let progress = JobProgress {
            worker: self,
            job_id: job.id,
        };
        let analysed = analyse(
            &game.start_fen,
            &game.moves,
            self.source.as_ref(),
            self.config.depth,
            have,
            &progress,
        )
        .await;

        match analysed {
            Ok(evals) => {
                let summary = match summarise(&game.start_fen, &game.moves, &evals) {
                    Ok(s) => s,
                    Err(e) => return self.unreadable(&job, skeleton(SKIPPED, None), e).await,
                };
                let mut record = skeleton(DONE, None);
                record.evals = evals;
                record.summary = Some(summary);
                record.analysed_at = (self.clock)();
                self.store.save_analysis(&record).await?;
                // Classifying needs no engine. If it fails here the game is picked up again by `classify_pending`.
                if let Err(e) = self.classify_one(&record).await {
                    logbook::job!(
                        warn,
                        "coach",
                        "{} {} analysed but not classified: {e}",
                        game.kind,
                        game.id
                    );
                }
                self.store
                    .finish_job(job.id, &self.id, (self.clock)())
                    .await?;
                job_log(
                    "info",
                    format!(
                        "analysed {} {} plies={} resumed_from={resumed} took={}ms",
                        game.kind,
                        game.id,
                        game.moves.len(),
                        started.elapsed().as_millis()
                    ),
                    job.id,
                    &self.id,
                );
                Ok(RunOutcome::Analysed {
                    kind: game.kind,
                    id: game.id,
                })
            }
            Err(AnalyseError::Lost) => {
                logbook::job!(
                    warn,
                    "coach",
                    "{} {} was taken over by another worker",
                    game.kind,
                    game.id
                );
                Ok(RunOutcome::Lost)
            }
            Err(e @ AnalyseError::Unreadable(_)) => {
                self.unreadable(&job, skeleton(SKIPPED, None), e).await
            }
            Err(AnalyseError::Engine(e)) => self.engine_failed(&job, e).await,
        }
    }

    async fn unreadable(
        &self,
        job: &Job,
        mut record: AnalysisRecord,
        why: AnalyseError,
    ) -> StoreResult<RunOutcome> {
        let reason = why.to_string();
        record.reason = Some(reason.clone());
        self.store.save_analysis(&record).await?;
        self.store
            .finish_job(job.id, &self.id, (self.clock)())
            .await?;
        logbook::job!(
            warn,
            "coach",
            "skipped {} {}: {reason}",
            job.source_kind,
            job.source_id
        );
        Ok(RunOutcome::Skipped(reason))
    }

    /// The engine failed in the middle of a game. If it cannot even evaluate the start position it is the engine that is
    /// ill, and the job is not blamed; if it can, something about this game is the trouble, and the attempt counts.
    async fn engine_failed(&self, job: &Job, e: EvalError) -> StoreResult<RunOutcome> {
        let now = (self.clock)();
        let engine_down = match &e {
            EvalError::Busy(_) => true,
            EvalError::Unavailable(_) => self.source.evaluate(START_FEN, 1).await.is_err(),
            EvalError::Invalid(_) => false,
        };
        if !engine_down && job.attempts >= MAX_ATTEMPTS {
            let why = format!("given up on after {} attempts: {e}", job.attempts);
            self.store.kill_job(job.id, &self.id, &why, now).await?;
            logbook::job!(
                error,
                "coach",
                "{} {} {why}",
                job.source_kind,
                job.source_id
            );
            return Ok(RunOutcome::Dead(why));
        }
        let jitter = (job.id % 100) as f64 / 100.0;
        let wait = retry_delay(job.attempts.max(1), jitter);
        let run_after =
            now + chrono::Duration::from_std(wait).unwrap_or_else(|_| chrono::Duration::hours(1));
        self.store
            .retry_job(
                job.id,
                &self.id,
                run_after,
                &e.to_string(),
                now,
                engine_down,
            )
            .await?;
        logbook::job!(
            warn,
            "coach",
            "{} {} will be tried again in {}s (attempt {}, engine_down={engine_down}): {e}",
            job.source_kind,
            job.source_id,
            wait.as_secs(),
            job.attempts
        );
        Ok(RunOutcome::Retrying {
            reason: e.to_string(),
            engine_down,
        })
    }

    /// Runs until `stop` says to stop: looks for games now and then, and works through the queue.
    pub async fn run(&self, mut stop: tokio::sync::watch::Receiver<bool>) {
        logbook::job!(
            info,
            "coach",
            "worker {} started (depth {})",
            self.id,
            self.config.depth
        );
        let mut next_look = tokio::time::Instant::now();
        let mut engine_pause = Duration::from_secs(30);
        loop {
            if *stop.borrow() {
                break;
            }
            if tokio::time::Instant::now() >= next_look {
                if let Err(e) = self.discover().await {
                    logbook::job!(warn, "coach", "looking for games failed: {e}");
                }
                if let Err(e) = self.classify_pending().await {
                    logbook::job!(warn, "coach", "classifying games failed: {e}");
                }
                next_look = tokio::time::Instant::now() + self.config.discover_every;
            }
            let pause = match self.run_one().await {
                Ok(RunOutcome::Idle) => Some(self.config.idle_pause),
                Ok(RunOutcome::Retrying {
                    engine_down: true, ..
                }) => {
                    let p = engine_pause;
                    engine_pause = (engine_pause * 2).min(Duration::from_secs(300));
                    Some(p)
                }
                Ok(_) => {
                    engine_pause = Duration::from_secs(30);
                    None
                }
                Err(e) => {
                    logbook::job!(warn, "coach", "the database failed: {e}");
                    Some(self.config.idle_pause * 2)
                }
            };
            if let Some(pause) = pause {
                tokio::select! {
                    _ = tokio::time::sleep(pause) => {}
                    _ = stop.changed() => {}
                }
            }
        }
        logbook::job!(info, "coach", "worker {} stopped", self.id);
    }
}

/// One line of the jobs log about one job, with the job in `job_id`.
fn job_log(level: &str, message: String, job_id: u64, worker: &str) {
    // The record always has a message and a known level, so this cannot fail.
    let _ = logbook::log_value(serde_json::json!({
        "log_type": "job",
        "level": level,
        "component": "coach",
        "job_id": job_id,
        "worker": worker,
        "log_message": message,
    }));
}

/// Saves what has been got through, so a worker that dies does not start the game again from the beginning.
struct JobProgress<'a> {
    worker: &'a Worker,
    job_id: u64,
}

#[async_trait]
impl Progress for JobProgress<'_> {
    async fn saved(&self, so_far: &[PlyEval]) -> bool {
        let Ok(json) = serde_json::to_string(so_far) else {
            return true;
        };
        let w = self.worker;
        w.store
            .checkpoint_job(
                self.job_id,
                &w.id,
                &json,
                (w.clock)(),
                w.config.lease_seconds,
            )
            .await
            .unwrap_or(false)
    }
}
