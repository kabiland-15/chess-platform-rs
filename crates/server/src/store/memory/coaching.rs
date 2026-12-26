//! The coach's tables, in memory. Behaves like the MySQL ones (`../mysql/coaching.rs`); one shared test runs against both.

use std::collections::HashMap;

use async_trait::async_trait;
use chrono::{Duration, NaiveDateTime};
use coach::counters::Category;
use coach::ports::{
    CounterRow, DONE as ANALYSED, Example, ImportInfo, ImportSaved, ImportedGame, LessonGame,
    LessonMove, Opponent, PeerTotal,
};
use coach::ports::{DONE, SKIPPED};
use coach::summary::Phase;
use coach::{
    AnalysisRecord, Classification, CoachStatus, CoachStore, Discovery, GameRef, GameSource, Job,
    NewJob, QueueStats, SourceMove, StoreResult, job::dedupe_key,
};

use super::MemoryStore;

#[derive(Default)]
pub(super) struct CoachData {
    jobs: Vec<JobRow>,
    next_id: u64,
    analyses: HashMap<(String, String, u32), AnalysisRecord>,
    classifications: HashMap<(String, String, u32), Classification>,
    imports: Vec<ImportedGame>,
    plans: Vec<coach::plan::Plan>,
}

struct JobRow {
    id: u64,
    kind: String,
    dedupe_key: String,
    source_kind: String,
    source_id: String,
    priority: u8,
    status: &'static str,
    attempts: u32,
    run_after: NaiveDateTime,
    lease_until: Option<NaiveDateTime>,
    locked_by: Option<String>,
    checkpoint: Option<String>,
    #[allow(dead_code)]
    last_error: Option<String>,
}

/// A finished game that is worth looking at, with the people in it.
struct Candidate {
    kind: &'static str,
    id: String,
    finished_at: NaiveDateTime,
    people: Vec<String>,
}

impl super::Inner {
    /// Every finished game that passes the rules in `q`, whether or not it has been looked at.
    fn eligible(&self, q: &Discovery) -> Vec<Candidate> {
        let window = q.now - Duration::days(q.window_days);
        let idle = q.now - Duration::minutes(q.idle_minutes);
        let mut out = Vec::new();
        for m in self.matches.values() {
            let finished = m.finished_at.unwrap_or(m.updated_at);
            if m.status != "FINISHED"
                || m.moves.len() < q.min_plies as usize
                || finished < window
                || finished > q.now
            {
                continue;
            }
            out.push(Candidate {
                kind: "MATCH",
                id: m.id.clone(),
                finished_at: finished,
                people: [&m.white, &m.black]
                    .into_iter()
                    .flatten()
                    .map(|s| s.subject.clone())
                    .collect(),
            });
        }
        for g in self.games.values() {
            let Some(owner) = &g.owner else { continue };
            if g.mode != "PLAY"
                || g.moves.len() < q.min_plies as usize
                || g.updated_at > idle
                || g.updated_at < window
            {
                continue;
            }
            out.push(Candidate {
                kind: "GAME",
                id: g.id.clone(),
                finished_at: g.updated_at,
                people: vec![owner.clone()],
            });
        }
        let import_window = q.now - Duration::days(q.import_window_days);
        for i in &self.coaching.imports {
            if i.moves.len() < q.min_plies as usize
                || i.played_at < import_window
                || i.played_at > q.now
            {
                continue;
            }
            out.push(Candidate {
                kind: "IMPORTED",
                id: i.id.clone(),
                finished_at: i.played_at,
                people: vec![i.subject.clone()],
            });
        }
        out
    }

    fn analysed(&self, kind: &str, id: &str, version: u32) -> bool {
        self.coaching
            .analyses
            .contains_key(&(kind.to_string(), id.to_string(), version))
    }
}

#[async_trait]
impl CoachStore for MemoryStore {
    async fn discover(&self, q: &Discovery, limit: u32) -> StoreResult<Vec<GameRef>> {
        let inner = self.lock();
        let mut found: Vec<GameRef> = inner
            .eligible(q)
            .into_iter()
            .filter(|c| !inner.analysed(c.kind, &c.id, q.version))
            .filter(|c| {
                let key = dedupe_key(coach::job::ANALYSE_GAME, c.kind, &c.id, q.version);
                !inner.coaching.jobs.iter().any(|j| j.dedupe_key == key)
            })
            .map(|c| GameRef {
                kind: c.kind.into(),
                id: c.id,
                finished_at: c.finished_at,
            })
            .collect();
        found.sort_by(|a, b| b.finished_at.cmp(&a.finished_at).then(a.id.cmp(&b.id)));
        found.truncate(limit as usize);
        Ok(found)
    }

    async fn count_waiting(&self, q: &Discovery, subject: &str) -> StoreResult<u32> {
        let inner = self.lock();
        Ok(inner
            .eligible(q)
            .into_iter()
            .filter(|c| c.people.iter().any(|p| p == subject))
            .filter(|c| !inner.analysed(c.kind, &c.id, q.version))
            .count() as u32)
    }

    async fn load_source(&self, kind: &str, id: &str) -> StoreResult<Option<GameSource>> {
        let inner = self.lock();
        let moves = |recs: &[crate::store::MoveRec]| {
            recs.iter()
                .map(|m| SourceMove {
                    uci: m.uci.clone(),
                    think_ms: m.think_ms,
                })
                .collect::<Vec<_>>()
        };
        Ok(match kind {
            "MATCH" => inner.matches.get(id).map(|m| GameSource {
                kind: "MATCH".into(),
                id: m.id.clone(),
                start_fen: m.start_fen.clone(),
                moves: moves(&m.moves),
                white: m.white.as_ref().map(|s| s.subject.clone()),
                black: m.black.as_ref().map(|s| s.subject.clone()),
                played_at: m.finished_at.unwrap_or(m.updated_at),
                opponent: Opponent::Human,
                result: recorded_result(m.result.as_ref()),
            }),
            "GAME" => inner.games.get(id).map(|g| {
                let human = if g.human_color == "WHITE" {
                    (g.owner.clone(), None)
                } else {
                    (None, g.owner.clone())
                };
                GameSource {
                    kind: "GAME".into(),
                    id: g.id.clone(),
                    start_fen: g.start_fen.clone(),
                    moves: moves(&g.moves),
                    white: human.0,
                    black: human.1,
                    played_at: g.updated_at,
                    opponent: Opponent::from_skill(g.skill_level),
                    result: recorded_result(g.result.as_ref()),
                }
            }),
            "IMPORTED" => inner
                .coaching
                .imports
                .iter()
                .find(|i| i.id == id)
                .map(|i| GameSource {
                    kind: "IMPORTED".into(),
                    id: i.id.clone(),
                    start_fen: i.start_fen.clone(),
                    moves: i
                        .moves
                        .iter()
                        .map(|uci| SourceMove {
                            uci: uci.clone(),
                            think_ms: None,
                        })
                        .collect(),
                    white: i.white.then(|| i.subject.clone()),
                    black: (!i.white).then(|| i.subject.clone()),
                    played_at: i.played_at,
                    opponent: Opponent::Imported,
                    result: Some(i.result),
                }),
            _ => None,
        })
    }

    async fn save_import(&self, g: &ImportedGame, max_total: u32) -> StoreResult<ImportSaved> {
        let mut inner = self.lock();
        let mine = inner
            .coaching
            .imports
            .iter()
            .filter(|i| i.subject == g.subject);
        let (have, dup) = mine.fold((0u32, false), |(n, d), i| {
            (n + 1, d || i.fingerprint == g.fingerprint)
        });
        if dup {
            return Ok(ImportSaved::Duplicate);
        }
        if have >= max_total {
            return Ok(ImportSaved::QuotaFull);
        }
        inner.coaching.imports.push(g.clone());
        Ok(ImportSaved::Saved)
    }

    async fn save_plan(&self, plan: &coach::plan::Plan) -> StoreResult<bool> {
        let mut inner = self.lock();
        let data = &mut inner.coaching;
        if data
            .plans
            .iter()
            .any(|p| p.subject == plan.subject && p.week_start == plan.week_start)
        {
            return Ok(false);
        }
        data.plans.push(plan.clone());
        Ok(true)
    }

    async fn plan_of(
        &self,
        subject: &str,
        week: chrono::NaiveDate,
    ) -> StoreResult<Option<coach::plan::Plan>> {
        let inner = self.lock();
        let data = &inner.coaching;
        Ok(data
            .plans
            .iter()
            .find(|p| p.subject == subject && p.week_start == week)
            .cloned())
    }

    async fn plans_before(
        &self,
        subject: &str,
        week: chrono::NaiveDate,
        limit: u32,
    ) -> StoreResult<Vec<coach::plan::Plan>> {
        let inner = self.lock();
        let data = &inner.coaching;
        let mut found: Vec<coach::plan::Plan> = data
            .plans
            .iter()
            .filter(|p| p.subject == subject && p.week_start < week)
            .cloned()
            .collect();
        found.sort_by_key(|p| std::cmp::Reverse(p.week_start));
        found.truncate(limit as usize);
        Ok(found)
    }

    async fn item_kind(
        &self,
        subject: &str,
        item_id: &str,
    ) -> StoreResult<Option<coach::plan::Kind>> {
        let inner = self.lock();
        Ok(inner
            .coaching
            .plans
            .iter()
            .filter(|p| p.subject == subject)
            .flat_map(|p| p.items.iter())
            .find(|i| i.id == item_id)
            .map(|i| i.kind))
    }

    async fn mark_item(
        &self,
        subject: &str,
        item_id: &str,
        mark: coach::plan::Mark,
        now: NaiveDateTime,
    ) -> StoreResult<bool> {
        let mut inner = self.lock();
        let data = &mut inner.coaching;
        for plan in data.plans.iter_mut().filter(|p| p.subject == subject) {
            if let Some(item) = plan.items.iter_mut().find(|i| i.id == item_id) {
                match mark {
                    coach::plan::Mark::Done => {
                        item.done_at = item.done_at.or(Some(now));
                        item.skipped_at = None;
                    }
                    coach::plan::Mark::Skip => {
                        item.skipped_at = item.skipped_at.or(Some(now));
                        item.done_at = None;
                    }
                }
                return Ok(true);
            }
        }
        Ok(false)
    }

    async fn list_imports(
        &self,
        subject: &str,
        version: u32,
        limit: u32,
    ) -> StoreResult<Vec<ImportInfo>> {
        let inner = self.lock();
        let mut out: Vec<ImportInfo> = inner
            .coaching
            .imports
            .iter()
            .filter(|i| i.subject == subject)
            .map(|i| {
                let analysis =
                    inner
                        .coaching
                        .analyses
                        .get(&("IMPORTED".to_string(), i.id.clone(), version));
                ImportInfo {
                    id: i.id.clone(),
                    played_at: i.played_at,
                    imported_at: i.imported_at,
                    white_name: i.white_name.clone(),
                    black_name: i.black_name.clone(),
                    white: i.white,
                    result: i.result,
                    plies: i.moves.len() as u32,
                    status: match analysis.map(|a| a.status.as_str()) {
                        Some(s) if s == ANALYSED => "ANALYSED".into(),
                        Some(_) => "SKIPPED".into(),
                        None => "WAITING".into(),
                    },
                    reason: analysis.and_then(|a| a.reason.clone()),
                }
            })
            .collect();
        out.sort_by(|a, b| b.played_at.cmp(&a.played_at).then(a.id.cmp(&b.id)));
        out.truncate(limit as usize);
        Ok(out)
    }

    async fn lesson_games(
        &self,
        subject: &str,
        version: u32,
        limit: u32,
    ) -> StoreResult<Vec<LessonGame>> {
        let inner = self.lock();
        let mut out: Vec<LessonGame> = inner
            .coaching
            .analyses
            .values()
            .filter(|a| a.version == version && a.status == DONE)
            .filter_map(|a| {
                let white = a.white.as_deref() == Some(subject);
                let black = a.black.as_deref() == Some(subject);
                let key = (a.source_kind.clone(), a.source_id.clone(), version);
                let c = inner.coaching.classifications.get(&key)?;
                (white || black).then(|| {
                    let mut moves: Vec<LessonMove> = c
                        .findings
                        .iter()
                        .filter(|f| f.subject == subject)
                        .map(|f| LessonMove {
                            san: f.san.clone(),
                            grade: f.grade.clone(),
                            swing: coach::lesson::Swing {
                                ply: f.ply,
                                eval_before: f.eval_before,
                                eval_after: f.eval_after,
                                win_loss: f.win_loss,
                            },
                        })
                        .collect();
                    moves.sort_by_key(|m| m.swing.ply);
                    LessonGame {
                        kind: a.source_kind.clone(),
                        id: a.source_id.clone(),
                        played_at: a.played_at,
                        opponent: c.opponent,
                        white,
                        black,
                        moves,
                    }
                })
            })
            .collect();
        out.sort_by(|a, b| {
            b.played_at
                .cmp(&a.played_at)
                .then_with(|| (&a.kind, &a.id).cmp(&(&b.kind, &b.id)))
        });
        out.truncate(limit as usize);
        Ok(out)
    }

    async fn delete_import(&self, subject: &str, id: &str) -> StoreResult<bool> {
        let mut inner = self.lock();
        let before = inner.coaching.imports.len();
        inner
            .coaching
            .imports
            .retain(|i| !(i.id == id && i.subject == subject));
        if inner.coaching.imports.len() == before {
            return Ok(false);
        }
        let c = &mut inner.coaching;
        c.analyses.retain(|k, _| !(k.0 == "IMPORTED" && k.1 == id));
        c.classifications
            .retain(|k, _| !(k.0 == "IMPORTED" && k.1 == id));
        c.jobs
            .retain(|j| !(j.source_kind == "IMPORTED" && j.source_id == id));
        Ok(true)
    }

    async fn enqueue(&self, job: &NewJob) -> StoreResult<bool> {
        let mut inner = self.lock();
        if inner
            .coaching
            .jobs
            .iter()
            .any(|j| j.dedupe_key == job.dedupe_key)
        {
            return Ok(false);
        }
        inner.coaching.next_id += 1;
        let id = inner.coaching.next_id;
        inner.coaching.jobs.push(JobRow {
            id,
            kind: job.kind.clone(),
            dedupe_key: job.dedupe_key.clone(),
            source_kind: job.source_kind.clone(),
            source_id: job.source_id.clone(),
            priority: job.priority,
            status: "PENDING",
            attempts: 0,
            run_after: job.run_after,
            lease_until: None,
            locked_by: None,
            checkpoint: None,
            last_error: None,
        });
        Ok(true)
    }

    async fn claim_job(
        &self,
        worker: &str,
        now: NaiveDateTime,
        lease_seconds: i64,
    ) -> StoreResult<Option<Job>> {
        let mut inner = self.lock();
        let due = |j: &&mut JobRow| match j.status {
            "PENDING" | "RETRY" => j.run_after <= now,
            "RUNNING" => j.lease_until.is_some_and(|l| l < now),
            _ => false,
        };
        let Some(job) = inner
            .coaching
            .jobs
            .iter_mut()
            .filter(due)
            .min_by_key(|j| (j.priority, j.run_after, j.id))
        else {
            return Ok(None);
        };
        job.status = "RUNNING";
        job.attempts += 1;
        job.locked_by = Some(worker.to_string());
        job.lease_until = Some(now + Duration::seconds(lease_seconds));
        Ok(Some(Job {
            id: job.id,
            kind: job.kind.clone(),
            dedupe_key: job.dedupe_key.clone(),
            source_kind: job.source_kind.clone(),
            source_id: job.source_id.clone(),
            priority: job.priority,
            attempts: job.attempts,
            checkpoint: job.checkpoint.clone(),
        }))
    }

    async fn checkpoint_job(
        &self,
        id: u64,
        worker: &str,
        checkpoint: &str,
        now: NaiveDateTime,
        lease_seconds: i64,
    ) -> StoreResult<bool> {
        let mut inner = self.lock();
        let Some(job) = inner.coaching.jobs.iter_mut().find(|j| j.id == id) else {
            return Ok(false);
        };
        if job.status != "RUNNING" || job.locked_by.as_deref() != Some(worker) {
            return Ok(false);
        }
        job.checkpoint = Some(checkpoint.to_string());
        job.lease_until = Some(now + Duration::seconds(lease_seconds));
        Ok(true)
    }

    async fn finish_job(&self, id: u64, worker: &str, _now: NaiveDateTime) -> StoreResult<()> {
        let mut inner = self.lock();
        if let Some(job) = ours(&mut inner.coaching.jobs, id, worker) {
            job.status = "DONE";
            job.checkpoint = None;
            job.lease_until = None;
        }
        Ok(())
    }

    async fn retry_job(
        &self,
        id: u64,
        worker: &str,
        run_after: NaiveDateTime,
        error: &str,
        _now: NaiveDateTime,
        forgive: bool,
    ) -> StoreResult<()> {
        let mut inner = self.lock();
        if let Some(job) = ours(&mut inner.coaching.jobs, id, worker) {
            job.status = "RETRY";
            job.run_after = run_after;
            job.lease_until = None;
            job.last_error = Some(error.chars().take(255).collect());
            if forgive {
                job.attempts = job.attempts.saturating_sub(1);
            }
        }
        Ok(())
    }

    async fn kill_job(
        &self,
        id: u64,
        worker: &str,
        error: &str,
        _now: NaiveDateTime,
    ) -> StoreResult<()> {
        let mut inner = self.lock();
        if let Some(job) = ours(&mut inner.coaching.jobs, id, worker) {
            job.status = "DEAD";
            job.lease_until = None;
            job.last_error = Some(error.chars().take(255).collect());
        }
        Ok(())
    }

    async fn save_analysis(&self, record: &AnalysisRecord) -> StoreResult<()> {
        if record.source_kind == "IMPORTED"
            && !self
                .lock()
                .coaching
                .imports
                .iter()
                .any(|i| i.id == record.source_id)
        {
            return Ok(());
        }
        self.lock().coaching.analyses.insert(
            (
                record.source_kind.clone(),
                record.source_id.clone(),
                record.version,
            ),
            record.clone(),
        );
        Ok(())
    }

    async fn save_classification(&self, c: &Classification) -> StoreResult<()> {
        if c.source_kind == "IMPORTED"
            && !self
                .lock()
                .coaching
                .imports
                .iter()
                .any(|i| i.id == c.source_id)
        {
            return Ok(());
        }
        self.lock().coaching.classifications.insert(
            (c.source_kind.clone(), c.source_id.clone(), c.version),
            c.clone(),
        );
        Ok(())
    }

    async fn load_classification(
        &self,
        kind: &str,
        id: &str,
        version: u32,
    ) -> StoreResult<Option<Classification>> {
        Ok(self
            .lock()
            .coaching
            .classifications
            .get(&(kind.to_string(), id.to_string(), version))
            .cloned())
    }

    async fn styles_of(
        &self,
        subject: &str,
        version: u32,
        since: NaiveDateTime,
    ) -> StoreResult<Vec<coach::style::GameStyle>> {
        let inner = self.lock();
        let mut rows: Vec<coach::style::GameStyle> = inner
            .coaching
            .classifications
            .values()
            .filter(|c| c.version == version && c.played_at >= since)
            .flat_map(|c| c.styles.iter().filter(|s| s.subject == subject).cloned())
            .collect();
        rows.sort_by_key(|r| r.played_on);
        Ok(rows)
    }

    async fn counters_of(
        &self,
        subject: &str,
        version: u32,
        since: NaiveDateTime,
    ) -> StoreResult<Vec<CounterRow>> {
        let inner = self.lock();
        let mut rows = Vec::new();
        for c in inner.coaching.classifications.values() {
            if c.version != version || c.played_at < since {
                continue;
            }
            for k in c.counters.iter().filter(|k| k.subject == subject) {
                rows.push(CounterRow {
                    source_kind: c.source_kind.clone(),
                    source_id: c.source_id.clone(),
                    played_on: c.played_at,
                    category: k.category,
                    opponent: k.opponent,
                    phase: k.phase,
                    opportunities: k.opportunities,
                    failures: k.failures,
                    loss_sum: k.loss_sum,
                });
            }
        }
        rows.sort_by(|a, b| {
            (a.played_on, &a.source_id, a.category.code(), a.phase.code()).cmp(&(
                b.played_on,
                &b.source_id,
                b.category.code(),
                b.phase.code(),
            ))
        });
        Ok(rows)
    }

    async fn peer_totals(
        &self,
        exclude: &str,
        version: u32,
        since: NaiveDateTime,
        until: NaiveDateTime,
        min_opportunities: u32,
    ) -> StoreResult<Vec<PeerTotal>> {
        let inner = self.lock();
        // Per person and cell first, so a person with too little in a cell is left out of that cell.
        let mut per_person: HashMap<(String, Category, Opponent, Phase), (u64, u64)> =
            HashMap::new();
        for c in inner.coaching.classifications.values() {
            if c.version != version || c.played_at < since || c.played_at > until {
                continue;
            }
            for k in c.counters.iter().filter(|k| k.subject != exclude) {
                let e = per_person
                    .entry((k.subject.clone(), k.category, k.opponent, k.phase))
                    .or_default();
                e.0 += u64::from(k.opportunities);
                e.1 += u64::from(k.failures);
            }
        }
        let mut cells: HashMap<(Category, Opponent, Phase), PeerTotal> = HashMap::new();
        for ((_, category, opponent, phase), (opps, fails)) in per_person {
            if opps < u64::from(min_opportunities) {
                continue;
            }
            let cell = cells
                .entry((category, opponent, phase))
                .or_insert(PeerTotal {
                    category,
                    opponent,
                    phase,
                    people: 0,
                    opportunities: 0,
                    failures: 0,
                });
            cell.people += 1;
            cell.opportunities += opps;
            cell.failures += fails;
        }
        let mut out: Vec<PeerTotal> = cells.into_values().collect();
        out.sort_by_key(|p| (p.category, p.opponent, p.phase));
        Ok(out)
    }

    async fn examples(
        &self,
        subject: &str,
        category: Category,
        opponent: Opponent,
        version: u32,
        since: NaiveDateTime,
        limit: u32,
    ) -> StoreResult<Vec<Example>> {
        let inner = self.lock();
        let mut found = Vec::new();
        for c in inner.coaching.classifications.values() {
            if c.version != version || c.played_at < since || c.opponent != opponent {
                continue;
            }
            for f in c.findings.iter().filter(|f| f.subject == subject) {
                let belongs = match category {
                    Category::Accuracy => true,
                    Category::ConvertAdvantage => f.eval_before >= coach::counters::CLEAR_ADVANTAGE,
                    Category::HoldDefence => f.eval_before <= -coach::counters::CLEAR_ADVANTAGE,
                    Category::Missed(m) => f
                        .tags
                        .iter()
                        .any(|t| t.motif == m && t.role == coach::Role::Missed),
                    Category::Allowed(m) => f
                        .tags
                        .iter()
                        .any(|t| t.motif == m && t.role == coach::Role::Allowed),
                };
                if belongs {
                    found.push(Example {
                        source_kind: c.source_kind.clone(),
                        source_id: c.source_id.clone(),
                        ply: f.ply,
                        san: f.san.clone(),
                        best_san: f.best_san.clone(),
                        grade: f.grade.clone(),
                        cp_loss: f.cp_loss,
                        played_at: c.played_at,
                    });
                }
            }
        }
        found.sort_by(|a, b| {
            b.cp_loss
                .cmp(&a.cp_loss)
                .then(b.played_at.cmp(&a.played_at))
                .then(a.source_id.cmp(&b.source_id))
                .then(a.ply.cmp(&b.ply))
        });
        found.truncate(limit as usize);
        Ok(found)
    }

    async fn unclassified(
        &self,
        version: u32,
        classifier: u32,
        limit: u32,
    ) -> StoreResult<Vec<(String, String)>> {
        let inner = self.lock();
        let mut found: Vec<&AnalysisRecord> = inner
            .coaching
            .analyses
            .values()
            .filter(|a| a.version == version && a.status == DONE)
            .filter(|a| {
                inner
                    .coaching
                    .classifications
                    .get(&(a.source_kind.clone(), a.source_id.clone(), a.version))
                    .is_none_or(|c| c.classifier < classifier)
            })
            .collect();
        found.sort_by(|a, b| {
            a.analysed_at
                .cmp(&b.analysed_at)
                .then(a.source_id.cmp(&b.source_id))
        });
        Ok(found
            .into_iter()
            .take(limit as usize)
            .map(|a| (a.source_kind.clone(), a.source_id.clone()))
            .collect())
    }

    async fn load_analysis(
        &self,
        kind: &str,
        id: &str,
        version: u32,
    ) -> StoreResult<Option<AnalysisRecord>> {
        Ok(self
            .lock()
            .coaching
            .analyses
            .get(&(kind.to_string(), id.to_string(), version))
            .cloned())
    }

    async fn status_of(&self, q: &Discovery, subject: &str) -> StoreResult<CoachStatus> {
        let waiting = self.count_waiting(q, subject).await?;
        let inner = self.lock();
        let mut status = CoachStatus {
            waiting,
            ..CoachStatus::default()
        };
        for a in inner.coaching.analyses.values().filter(|a| {
            a.version == q.version
                && (a.white.as_deref() == Some(subject) || a.black.as_deref() == Some(subject))
        }) {
            match a.status.as_str() {
                DONE => {
                    status.analysed += 1;
                    status.last_analysed_at = status.last_analysed_at.max(Some(a.analysed_at));
                }
                SKIPPED => status.skipped += 1,
                _ => {}
            }
        }
        Ok(status)
    }

    async fn queue_stats(&self, now: NaiveDateTime) -> StoreResult<QueueStats> {
        let inner = self.lock();
        let mut stats = QueueStats::default();
        let mut oldest: Option<NaiveDateTime> = None;
        for j in &inner.coaching.jobs {
            match j.status {
                "PENDING" => {
                    stats.waiting += 1;
                    if j.run_after <= now {
                        oldest = Some(oldest.map_or(j.run_after, |o| o.min(j.run_after)));
                    }
                }
                "RETRY" => stats.retrying += 1,
                "RUNNING" => stats.running += 1,
                "DEAD" => stats.dead += 1,
                _ => {}
            }
        }
        stats.oldest_wait_seconds = oldest.map_or(0, |o| (now - o).num_seconds().max(0) as u64);
        Ok(stats)
    }
}

/// The job, if it is this worker's.
/// A result as the stores keep it, or `None` when it was never recorded (or is not one the coach reads).
pub(crate) fn recorded_result(
    rec: Option<&crate::store::ResultRec>,
) -> Option<chess_core::Outcome> {
    crate::store::convert::parse_result(rec?)
        .ok()
        .map(|r| r.outcome)
}

fn ours<'a>(jobs: &'a mut [JobRow], id: u64, worker: &str) -> Option<&'a mut JobRow> {
    jobs.iter_mut()
        .find(|j| j.id == id && j.status == "RUNNING" && j.locked_by.as_deref() == Some(worker))
}
