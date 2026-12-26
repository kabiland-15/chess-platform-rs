//! Puzzles from a person's own games.
//!
//! Once a day, for each person who has played a game nobody has looked at yet, the engine goes through their moves in that
//! game. Wherever they gave something away (an inaccuracy, a mistake, a blunder, or a forced mate they missed) the position
//! before the move becomes a puzzle: "you played this here; what was better?". Solving it means finding the engine's move
//! (or one as good).
//!
//! What makes a position worth a puzzle:
//!
//! * the move lost at least 50 centipawns, by the same grading the board uses (Inaccuracy, Mistake, Blunder), or it let a
//!   forced mate go;
//! * it is not an opening move (the first three moves of each side are skipped), the position was not already lost, and the
//!   person was not still winning easily after the move: nothing is learned from those;
//! * there is a clear answer: the engine's best move, plus any move within `accept_within_cp` of it, and no other move
//!   close behind them that would have been equally reasonable (a puzzle must not reject a good move);
//! * the position has more than one legal move.
//!
//! Two passes: a quick search of every one of the person's moves to find the candidates, then a deeper search of the worst
//! candidates to confirm them, so a move that only looked bad at a shallow depth is not turned into a puzzle.
//!
//! Once a day, per person, is enforced by the database: a run begins by claiming the day with one conditional write that
//! only one caller can win ([`Store::claim_run`]). So two ticks, two server instances, or a restart in the middle cannot make
//! a person's puzzles twice. If the engine is unavailable the day is handed back, so the next tick tries again.

use std::sync::Arc;
use std::time::Duration;

use chess_core::score::{self, GOOD_BELOW, INACCURACY_BELOW, MISTAKE_BELOW};
use chess_core::{Color, Position, Score};
use chrono::{NaiveDate, NaiveDateTime, Timelike, Utc};
use engine::{
    ChessEngine, EngineError, EngineLine, Lane, PositionSpec, SearchLimit, SearchRequest,
};
use uuid::Uuid;

use crate::config::PuzzleConfig;
use crate::error::ApiError;
use crate::store::convert::{self, parse_color};
use crate::store::{
    PuzzleRecord, PuzzleSummary, RunOutcome, SourceGame, Store, StoreError, severity_rank,
};

/// The first this many half moves of a game are not looked at: opening moves are mostly theory, with many equal answers.
const OPENING_PLIES: usize = 6;
/// A position the person was already this far behind in is not a puzzle: nothing they played would have mattered.
const ALREADY_LOST_BELOW: i32 = -350;
/// A move after which the person was still this far ahead is not a puzzle: it did not cost them the game.
const STILL_WINNING_ABOVE: i32 = 500;
/// How many of the engine's lines are looked at: enough to see whether the best move stands alone.
const LINES: u32 = 3;
/// A puzzle shows the best line only this far.
const LINE_PLIES: usize = 6;
/// How long to wait, and how often, when the engine says it is busy.
const BUSY_PAUSE: Duration = Duration::from_secs(2);
const BUSY_TRIES: u32 = 15;
/// Only this many people are picked up per look.
const DUE_BATCH: u32 = 50;

/// What a move cost, and what the engine thought of the position it was played in.
struct Assessment {
    lines: Vec<EngineLine>,
    /// The engine's evaluation of the position before the move, for the person who moved.
    best: Score,
    /// The evaluation after the move that was played, for the same person.
    after: Score,
}

impl Assessment {
    fn loss(&self) -> i32 {
        score::centipawn_loss(self.best, self.after)
    }
}

/// A puzzle that has been found but not yet stored.
struct Candidate {
    ply: u32,
    fen: String,
    side: Color,
    played_uci: String,
    played_san: String,
    kind: &'static str,
    loss: i32,
    solution_uci: String,
    solution_san: String,
    accepted: Vec<String>,
    line_san: Vec<String>,
}

/// How a person's run for the day ended.
#[derive(Debug, PartialEq, Eq)]
pub enum RunResult {
    /// Somebody else (or an earlier run today) already has the day.
    Skipped,
    Done {
        games_scanned: u32,
        puzzles_made: u32,
    },
    /// The engine could not be used. The day was handed back.
    EngineUnavailable(String),
}

pub struct PuzzleService {
    store: Arc<dyn Store>,
    engine: Arc<dyn ChessEngine>,
    config: PuzzleConfig,
    /// One look for people who are due at a time, whoever asks.
    tick: tokio::sync::Mutex<()>,
}

fn for_mover(white_pov: Score, mover: Color) -> Score {
    if mover == Color::White {
        white_pov
    } else {
        white_pov.negate()
    }
}

fn value_for(line: &EngineLine, mover: Color) -> i32 {
    score::value(for_mover(line.score, mover))
}

impl PuzzleService {
    pub fn new(
        store: Arc<dyn Store>,
        engine: Arc<dyn ChessEngine>,
        config: PuzzleConfig,
    ) -> PuzzleService {
        PuzzleService {
            store,
            engine,
            config,
            tick: tokio::sync::Mutex::new(()),
        }
    }

    pub fn config(&self) -> &PuzzleConfig {
        &self.config
    }

    // ------------------------------------------------------------------ the daily job

    /// Makes the puzzles of everyone who is due, if it is time. Safe to call as often as you like: a person is done once a
    /// day whoever calls and however often. Returns how many people were done.
    pub async fn run_due(&self, now: NaiveDateTime) -> Result<u32, StoreError> {
        if !logbook::branch!("puzzles.enabled", self.config.enabled)
            || logbook::branch!(
                "puzzles.before_start_hour",
                now.time().hour() < self.config.start_hour_utc,
                hour = now.time().hour(),
                start = self.config.start_hour_utc
            )
        {
            return Ok(0);
        }
        let Ok(_alone) = self.tick.try_lock() else {
            return Ok(0);
        };
        let today = now.date();
        let mut done = 0;
        loop {
            let due = self.store.users_due(today, now, DUE_BATCH).await?;
            logbook::job!(
                debug,
                "puzzles",
                "looked for people who are due: {} found",
                due.len()
            );
            if due.is_empty() {
                return Ok(done);
            }
            let mut progressed = false;
            for subject in due {
                match self
                    .run_user(&subject, today, Utc::now().naive_utc())
                    .await?
                {
                    RunResult::Done { .. } => {
                        done += 1;
                        progressed = true;
                    }
                    RunResult::Skipped => {}
                    RunResult::EngineUnavailable(why) => {
                        logbook::job!(warn, "puzzles", "paused until the next look: {why}");
                        return Ok(done);
                    }
                }
            }
            if !progressed {
                return Ok(done);
            }
        }
    }

    /// Makes one person's puzzles for `today`, if nobody has yet. Every line it writes (here, and the engine's searches it
    /// asks for) carries the same run id, so one run can be followed through the jobs log and the engine log.
    pub async fn run_user(
        &self,
        subject: &str,
        today: NaiveDate,
        now: NaiveDateTime,
    ) -> Result<RunResult, StoreError> {
        use tracing::Instrument;
        self.run_user_inner(subject, today, now)
            .instrument(logbook::scope(&logbook::new_id()))
            .await
    }

    async fn run_user_inner(
        &self,
        subject: &str,
        today: NaiveDate,
        now: NaiveDateTime,
    ) -> Result<RunResult, StoreError> {
        let claimed = self.store.claim_run(subject, today, now).await?;
        if !logbook::branch!("puzzles.day_claimed", claimed, user = subject) {
            return Ok(RunResult::Skipped);
        }
        job_log("info", "run started".into(), subject);
        let started = std::time::Instant::now();
        let sources = match self
            .store
            .unscanned_sources(subject, now, self.config.games_per_run)
            .await
        {
            Ok(s) => s,
            Err(e) => {
                let _ = self.store.release_run(subject, &e.to_string(), now).await;
                return Err(e);
            }
        };

        let mut candidates: Vec<(usize, Candidate)> = Vec::new();
        for (index, source) in sources.iter().enumerate() {
            match self.candidates_in(source).await {
                Ok(found) => candidates.extend(found.into_iter().map(|c| (index, c))),
                Err(GameError::Engine(e)) => {
                    // Nothing has been recorded yet, so the whole run can simply be tried again.
                    let why = e.to_string();
                    self.store.release_run(subject, &why, now).await?;
                    job_log(
                        "warn",
                        format!("engine unavailable, today was handed back: {why}"),
                        subject,
                    );
                    return Ok(RunResult::EngineUnavailable(why));
                }
                Err(GameError::Unreadable(why)) => {
                    logbook::job!(
                        warn,
                        "puzzles",
                        "skipped a game that cannot be read user={subject} {} {}: {why}",
                        source.kind,
                        source.id
                    );
                }
            }
        }

        let chosen = self.choose(candidates);
        let mut records = Vec::new();
        let mut found_in: std::collections::HashMap<String, u32> = Default::default();
        for (index, c) in chosen {
            let source = &sources[index];
            *found_in
                .entry(format!("{}:{}", source.kind, source.id))
                .or_default() += 1;
            records.push(PuzzleRecord {
                id: Uuid::new_v4().to_string(),
                subject: subject.to_string(),
                source_kind: source.kind.clone(),
                source_id: source.id.clone(),
                ply: c.ply,
                game_date: source.played_at.date(),
                fen: c.fen,
                side: convert::color_name(c.side).to_string(),
                played_uci: c.played_uci,
                played_san: c.played_san,
                kind: c.kind.to_string(),
                loss_cp: c.loss,
                solution_uci: c.solution_uci,
                solution_san: c.solution_san,
                accepted: c.accepted,
                line_san: c.line_san,
                depth: self.config.depth,
                status: "NEW".to_string(),
                attempts: 0,
                created_for: today,
                created_at: now,
                solved_at: None,
            });
        }
        let made = self.store.insert_puzzles(&records).await?;
        for source in &sources {
            let found = found_in
                .get(&format!("{}:{}", source.kind, source.id))
                .copied()
                .unwrap_or(0);
            self.store
                .mark_scanned(subject, &source.kind, &source.id, found, now)
                .await?;
        }
        let games = sources.len() as u32;
        self.store
            .finish_run(
                subject,
                &RunOutcome {
                    games_scanned: games,
                    puzzles_made: made,
                    message: None,
                },
                Utc::now().naive_utc(),
            )
            .await?;
        job_log(
            "info",
            format!(
                "run done games={games} made={made} took={}ms",
                started.elapsed().as_millis()
            ),
            subject,
        );
        Ok(RunResult::Done {
            games_scanned: games,
            puzzles_made: made,
        })
    }

    /// The best of everything found: the worst mistakes first, but no one game gives more than its share.
    fn choose(&self, mut candidates: Vec<(usize, Candidate)>) -> Vec<(usize, Candidate)> {
        candidates.sort_by(|(ai, a), (bi, b)| {
            severity_rank(a.kind)
                .cmp(&severity_rank(b.kind))
                .then(b.loss.cmp(&a.loss))
                .then(ai.cmp(bi))
                .then(a.ply.cmp(&b.ply))
        });
        let per_game = self.config.per_day.div_ceil(2).max(1) as usize;
        let mut taken: std::collections::HashMap<usize, usize> = Default::default();
        let mut chosen = Vec::new();
        for (index, candidate) in candidates {
            if chosen.len() >= self.config.per_day as usize {
                break;
            }
            let n = taken.entry(index).or_default();
            if *n < per_game {
                *n += 1;
                chosen.push((index, candidate));
            }
        }
        chosen
    }

    // ------------------------------------------------------------------ looking at a game

    async fn candidates_in(&self, source: &SourceGame) -> Result<Vec<Candidate>, GameError> {
        let me = parse_color(&source.color).map_err(|e| GameError::Unreadable(e.to_string()))?;
        let (plies, _) = convert::replay(&source.start_fen, &source.moves)
            .map_err(|e| GameError::Unreadable(e.to_string()))?;
        let scan_depth = self.config.depth.saturating_sub(2).max(6);

        // Pass one: every move of this person's, searched quickly.
        let mut suspects: Vec<(usize, i32, bool)> = Vec::new();
        for (i, ply) in plies.iter().enumerate() {
            let Some(before) = self.mine_to_assess(i, &ply.fen_before, me) else {
                continue;
            };
            let Some(assessment) = self
                .assess(&before, &ply.fen_after, &ply.uci, me, scan_depth, 1)
                .await?
            else {
                continue;
            };
            if assessment.loss() >= GOOD_BELOW {
                suspects.push((i, assessment.loss(), assessment.best.is_mate()));
            }
        }
        // The worst first, so the deeper pass spends its time where it counts.
        suspects.sort_by_key(|s| std::cmp::Reverse(s.1));
        suspects.truncate((self.config.per_day as usize * 2).max(4));

        // Pass two: the suspects, searched properly. Only what still holds up becomes a candidate.
        let mut found = Vec::new();
        for (i, _, _) in suspects {
            let ply = &plies[i];
            let before = Position::from_fen(&ply.fen_before)
                .map_err(|e| GameError::Unreadable(e.to_string()))?;
            let Some(assessment) = self
                .assess(
                    &before,
                    &ply.fen_after,
                    &ply.uci,
                    me,
                    self.config.depth,
                    LINES,
                )
                .await?
            else {
                continue;
            };
            if let Some(candidate) = self.candidate(
                i as u32,
                &before,
                ply.uci.clone(),
                ply.san.clone(),
                me,
                &assessment,
            ) {
                found.push(candidate);
            }
        }
        Ok(found)
    }

    /// The position before ply `i` if it is one of this person's moves worth looking at.
    fn mine_to_assess(&self, i: usize, fen_before: &str, me: Color) -> Option<Position> {
        if logbook::branch!("puzzle.skip.opening", i < OPENING_PLIES, ply = i) {
            return None;
        }
        let before = Position::from_fen(fen_before).ok()?;
        if before.turn() != me || before.result().is_some() {
            return None;
        }
        // A forced move teaches nothing.
        if logbook::branch!(
            "puzzle.skip.forced_move",
            before.legal_moves().ok()?.len() < 2,
            ply = i
        ) {
            return None;
        }
        Some(before)
    }

    /// Searches the position before a move (up to `lines` lines) and the position after it, and returns what the move cost.
    /// `None` when the engine gave nothing to go on.
    async fn assess(
        &self,
        before: &Position,
        fen_after: &str,
        played_uci: &str,
        me: Color,
        depth: u32,
        lines: u32,
    ) -> Result<Option<Assessment>, GameError> {
        let searched = self.search(&before.fen(), lines, depth).await?;
        let Some(top) = searched.lines.first() else {
            return Ok(None);
        };
        let best = for_mover(top.score, me);
        // The engine's first choice is by definition no mistake, so there is no need to search what follows it.
        if searched
            .best_move_uci
            .as_deref()
            .or(top.uci.first().map(String::as_str))
            == Some(played_uci)
        {
            return Ok(Some(Assessment {
                lines: searched.lines,
                best,
                after: best,
            }));
        }
        let after_position =
            Position::from_fen(fen_after).map_err(|e| GameError::Unreadable(e.to_string()))?;
        let after = if let Some(ended) = after_position.result() {
            if ended.reason == chess_core::Termination::Checkmate {
                Score::mate_in(0)
            } else {
                Score::centipawns(0)
            }
        } else {
            let result = self.search(fen_after, 1, depth).await?;
            let Some(line) = result.lines.first() else {
                return Ok(None);
            };
            for_mover(line.score, me)
        };
        Ok(Some(Assessment {
            lines: searched.lines,
            best,
            after,
        }))
    }

    /// Turns a confirmed assessment into a candidate, or says no because it would make a poor puzzle.
    fn candidate(
        &self,
        ply: u32,
        before: &Position,
        played_uci: String,
        played_san: String,
        me: Color,
        a: &Assessment,
    ) -> Option<Candidate> {
        let loss = a.loss();
        if logbook::branch!(
            "puzzle.skip.small_loss",
            loss < GOOD_BELOW,
            ply = ply,
            loss = loss
        ) {
            return None;
        }
        let best_v = score::value(a.best);
        let after_v = score::value(a.after);
        let missed_mate = matches!(a.best, Score::Mate(n) if n > 0)
            && !matches!(a.after, Score::Mate(n) if n > 0);
        if logbook::branch!(
            "puzzle.skip.already_lost",
            best_v <= ALREADY_LOST_BELOW,
            ply = ply,
            best = best_v
        ) {
            return None;
        }
        if logbook::branch!(
            "puzzle.skip.still_winning",
            after_v >= STILL_WINNING_ABOVE && !missed_mate,
            ply = ply,
            after = after_v
        ) {
            return None;
        }

        // The moves that solve it: the best, and any that are about as good.
        let tolerance = self.config.accept_within_cp.max(0);
        let ranked: Vec<(&EngineLine, i32)> =
            a.lines.iter().map(|l| (l, value_for(l, me))).collect();
        let (best_line, _) = ranked.first()?;
        let accepted: Vec<String> = ranked
            .iter()
            .filter(|(_, v)| *v >= best_v - tolerance)
            .filter_map(|(l, _)| l.uci.first().cloned())
            .collect();
        // Another good-looking move just behind them would make the puzzle unfair: skip it.
        let ambiguous = ranked.iter().any(|(l, v)| {
            *v < best_v - tolerance && *v >= best_v - 2 * tolerance && !l.uci.is_empty()
        });
        if logbook::branch!("puzzle.skip.ambiguous", ambiguous, ply = ply, best = best_v) {
            return None;
        }
        if logbook::branch!(
            "puzzle.skip.played_move_is_accepted",
            accepted.contains(&played_uci),
            ply = ply
        ) {
            return None;
        }

        let solution_uci = best_line.uci.first()?.clone();
        let line: Vec<String> = before
            .san_line(&best_line.uci)
            .into_iter()
            .take(LINE_PLIES)
            .collect();
        let solution_san = line.first()?.clone();
        let kind = if missed_mate {
            "MISSED_MATE"
        } else if loss >= MISTAKE_BELOW {
            "BLUNDER"
        } else if loss >= INACCURACY_BELOW {
            "MISTAKE"
        } else {
            "INACCURACY"
        };
        Some(Candidate {
            ply,
            fen: before.fen(),
            side: me,
            played_uci,
            played_san,
            kind,
            loss,
            solution_uci,
            solution_san,
            accepted,
            line_san: line,
        })
    }

    /// One search on the review engine (the lane nobody waits on), patient about the engine being busy.
    async fn search(
        &self,
        fen: &str,
        lines: u32,
        depth: u32,
    ) -> Result<engine::SearchResult, EngineError> {
        let mut tries = 0;
        loop {
            let request = SearchRequest::new(
                PositionSpec::fen(fen),
                20,
                lines,
                SearchLimit::Depth(depth),
                Lane::Review,
            )?;
            match self.engine.search(request).await {
                Err(EngineError::Busy { .. }) if tries < BUSY_TRIES => {
                    tries += 1;
                    tokio::time::sleep(BUSY_PAUSE).await;
                }
                other => return other,
            }
        }
    }

    // ------------------------------------------------------------------ what a person does with their puzzles

    pub async fn summary(&self, subject: &str) -> Result<PuzzleSummary, ApiError> {
        Ok(self.store.puzzle_summary(subject).await?)
    }

    pub async fn next(&self, subject: &str) -> Result<Option<PuzzleRecord>, ApiError> {
        Ok(self.store.next_puzzle(subject).await?)
    }

    pub async fn list(
        &self,
        subject: &str,
        status: Option<&str>,
        limit: u32,
    ) -> Result<Vec<PuzzleRecord>, ApiError> {
        Ok(self
            .store
            .list_puzzles(subject, status, limit.clamp(1, 200))
            .await?)
    }

    /// One of the person's own puzzles. Somebody else's is reported as missing.
    pub async fn get(&self, subject: &str, id: &str) -> Result<PuzzleRecord, ApiError> {
        self.store
            .get_puzzle(id)
            .await?
            .filter(|p| p.subject == subject)
            .ok_or_else(|| {
                ApiError::NotFound(format!("There is no puzzle with id '{id}' for you."))
            })
    }

    /// Checks a move. The move must be legal in the puzzle's position (a 400 listing the legal ones otherwise). If it solves
    /// the puzzle, the puzzle is marked solved; if not, the attempt is counted.
    pub async fn attempt(
        &self,
        subject: &str,
        id: &str,
        uci: &str,
    ) -> Result<(PuzzleRecord, bool), ApiError> {
        let mut puzzle = self.get(subject, id).await?;
        if puzzle.status != "NEW" {
            return Err(ApiError::Conflict(format!(
                "This puzzle is already {}.",
                if puzzle.status == "SOLVED" {
                    "solved"
                } else {
                    "given up on"
                }
            )));
        }
        let position = Position::from_fen(&puzzle.fen)?;
        let played = position.play(uci)?;
        puzzle.attempts += 1;
        let solved = puzzle.accepted.contains(&played.uci);
        if solved {
            puzzle.status = "SOLVED".into();
            puzzle.solved_at = Some(Utc::now().naive_utc());
        }
        self.store
            .save_puzzle_progress(
                &puzzle.id,
                &puzzle.status,
                puzzle.attempts,
                puzzle.solved_at,
            )
            .await?;
        Ok((puzzle, solved))
    }

    /// Gives up: the puzzle is closed and its answer can be shown.
    pub async fn give_up(&self, subject: &str, id: &str) -> Result<PuzzleRecord, ApiError> {
        let mut puzzle = self.get(subject, id).await?;
        if puzzle.status != "NEW" {
            return Err(ApiError::Conflict(
                "This puzzle is already finished.".into(),
            ));
        }
        puzzle.status = "GAVE_UP".into();
        puzzle.solved_at = Some(Utc::now().naive_utc());
        self.store
            .save_puzzle_progress(
                &puzzle.id,
                &puzzle.status,
                puzzle.attempts,
                puzzle.solved_at,
            )
            .await?;
        Ok(puzzle)
    }

    /// The UTC moment the next daily run can start: today at the start hour if that is still ahead, otherwise tomorrow's.
    pub fn next_run_after(&self, now: NaiveDateTime) -> NaiveDateTime {
        let at = |date: NaiveDate| {
            date.and_hms_opt(self.config.start_hour_utc.min(23), 0, 0)
                .expect("a valid time")
        };
        let today = at(now.date());
        if now < today {
            today
        } else {
            at(now.date() + chrono::Duration::days(1))
        }
    }
}

enum GameError {
    Engine(EngineError),
    /// The game cannot be read or replayed. It is skipped.
    Unreadable(String),
}

impl From<EngineError> for GameError {
    fn from(e: EngineError) -> Self {
        // A request the engine called invalid is about this game, not about the engine being away.
        match e {
            EngineError::Invalid(why) => GameError::Unreadable(why),
            other => GameError::Engine(other),
        }
    }
}

/// Starts the job that makes everyone's puzzles. It looks every `tick_seconds`; a person is only done once a day.
pub fn spawn(service: Arc<PuzzleService>) {
    if !service.config.enabled {
        tracing::info!("The daily puzzle job is switched off (CHESS_PUZZLES_ENABLED).");
        return;
    }
    tracing::info!(
        "Daily puzzles: each person once a day from {:02}:00 UTC, up to {} puzzles from up to {} games.",
        service.config.start_hour_utc,
        service.config.per_day,
        service.config.games_per_run
    );
    tokio::spawn(async move {
        let mut tick =
            tokio::time::interval(Duration::from_secs(service.config.tick_seconds.max(10)));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tick.tick().await;
            if let Err(e) = service.run_due(Utc::now().naive_utc()).await {
                logbook::job!(
                    error,
                    "puzzles",
                    "a look for people who are due failed: {e}"
                );
            }
        }
    });
}

/// One line of the jobs log about one person's run, with the person in `user_id`.
fn job_log(level: &str, message: String, subject: &str) {
    // The record always has a message and a known level, so this cannot fail.
    let _ = logbook::log_value(serde_json::json!({
        "log_type": "job",
        "level": level,
        "component": "puzzles",
        "user_id": subject,
        "log_message": message,
    }));
}
