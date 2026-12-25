//! The store in memory. Behaves like the MySQL one, forgets everything on exit.

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;

use async_trait::async_trait;
use chrono::{Duration, NaiveDate, NaiveDateTime};

use super::*;

mod coaching;

#[derive(Default)]
struct Inner {
    games: HashMap<String, GameRecord>,
    matches: HashMap<String, MatchRecord>,
    puzzles: Vec<PuzzleRecord>,
    scans: HashSet<(String, String, String)>,
    runs: HashMap<String, Run>,
    settings: HashMap<String, SettingsRecord>,
    coaching: coaching::CoachData,
    evals: HashMap<String, Vec<(String, String)>>,
    reviews: HashMap<String, Review>,
    tickets: HashMap<String, (String, String, NaiveDateTime)>,
}

#[derive(Default)]
struct Review {
    lease_until: Option<NaiveDateTime>,
    again: bool,
    error: Option<String>,
}

struct Run {
    last_run_date: NaiveDate,
    previous_run_date: NaiveDate,
    status: String,
    started_at: NaiveDateTime,
    puzzles_made: u32,
}

#[derive(Default)]
pub struct MemoryStore {
    inner: Mutex<Inner>,
}

impl MemoryStore {
    pub fn new() -> MemoryStore {
        MemoryStore::default()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().expect("store lock")
    }
}

fn epoch() -> NaiveDate {
    NaiveDate::from_ymd_opt(1970, 1, 1).expect("a date")
}

impl Inner {
    /// Every game some person played, from that person's side, that is long enough and recent enough to look at.
    fn sources(&self, now: NaiveDateTime) -> Vec<(String, SourceGame)> {
        let window = now - Duration::days(SCAN_WINDOW_DAYS);
        let idle = now - Duration::minutes(GAME_IDLE_MINUTES);
        let mut out = Vec::new();
        for m in self.matches.values() {
            let finished = m.finished_at.unwrap_or(m.updated_at);
            if m.status != "FINISHED"
                || m.moves.len() < MIN_SCANNED_PLIES as usize
                || finished < window
            {
                continue;
            }
            for (seat, color) in [(&m.white, "WHITE"), (&m.black, "BLACK")] {
                if let Some(seat) = seat {
                    out.push((
                        seat.subject.clone(),
                        SourceGame {
                            kind: "MATCH".into(),
                            id: m.id.clone(),
                            color: color.into(),
                            start_fen: m.start_fen.clone(),
                            moves: m.moves.clone(),
                            played_at: finished,
                        },
                    ));
                }
            }
        }
        for g in self.games.values() {
            let Some(owner) = &g.owner else { continue };
            if g.mode != "PLAY"
                || g.moves.len() < MIN_SCANNED_PLIES as usize
                || g.updated_at > idle
                || g.updated_at < window
            {
                continue;
            }
            out.push((
                owner.clone(),
                SourceGame {
                    kind: "GAME".into(),
                    id: g.id.clone(),
                    color: g.human_color.clone(),
                    start_fen: g.start_fen.clone(),
                    moves: g.moves.clone(),
                    played_at: g.updated_at,
                },
            ));
        }
        out
    }

    fn unscanned(&self, now: NaiveDateTime) -> Vec<(String, SourceGame)> {
        self.sources(now)
            .into_iter()
            .filter(|(subject, g)| {
                !self
                    .scans
                    .contains(&(subject.clone(), g.kind.clone(), g.id.clone()))
            })
            .collect()
    }
}

#[async_trait]
impl Store for MemoryStore {
    async fn ping(&self) -> StoreResult<()> {
        Ok(())
    }

    async fn save_eval(&self, game_id: &str, fen: &str, eval: &str) -> StoreResult<()> {
        let mut inner = self.lock();
        let evals = inner.evals.entry(game_id.into()).or_default();
        match evals.iter_mut().find(|(f, _)| f == fen) {
            Some(found) => found.1 = eval.into(),
            None => evals.push((fen.into(), eval.into())),
        }
        let over = evals.len().saturating_sub(MAX_REVIEWED_POSITIONS);
        evals.drain(..over);
        Ok(())
    }

    async fn load_evals(&self, game_id: &str) -> StoreResult<Vec<(String, String)>> {
        Ok(self.lock().evals.get(game_id).cloned().unwrap_or_default())
    }

    async fn review_request(&self, game_id: &str, now: NaiveDateTime) -> StoreResult<bool> {
        let mut inner = self.lock();
        let review = inner.reviews.entry(game_id.into()).or_default();
        if review.lease_until.is_some_and(|u| u > now) {
            review.again = true;
            return Ok(false);
        }
        review.lease_until = Some(now + Duration::seconds(REVIEW_LEASE_SECONDS));
        review.again = false;
        Ok(true)
    }

    async fn review_continue(&self, game_id: &str, now: NaiveDateTime) -> StoreResult<bool> {
        let mut inner = self.lock();
        let review = inner.reviews.entry(game_id.into()).or_default();
        let again = std::mem::take(&mut review.again);
        review.lease_until = again.then(|| now + Duration::seconds(REVIEW_LEASE_SECONDS));
        Ok(again)
    }

    async fn review_progress(&self, game_id: &str, now: NaiveDateTime) -> StoreResult<()> {
        let mut inner = self.lock();
        let review = inner.reviews.entry(game_id.into()).or_default();
        review.error = None;
        review.lease_until = Some(now + Duration::seconds(REVIEW_LEASE_SECONDS));
        Ok(())
    }

    async fn review_fail(&self, game_id: &str, error: &str) -> StoreResult<()> {
        let mut inner = self.lock();
        let review = inner.reviews.entry(game_id.into()).or_default();
        review.lease_until = None;
        review.again = false;
        review.error = Some(error.chars().take(500).collect());
        Ok(())
    }

    async fn review_state(
        &self,
        game_id: &str,
        now: NaiveDateTime,
    ) -> StoreResult<(bool, Option<String>)> {
        Ok(self.lock().reviews.get(game_id).map_or((false, None), |r| {
            (r.lease_until.is_some_and(|u| u > now), r.error.clone())
        }))
    }

    async fn save_ticket(
        &self,
        ticket: &str,
        subject: &str,
        match_id: &str,
        expires: NaiveDateTime,
        now: NaiveDateTime,
    ) -> StoreResult<()> {
        let mut inner = self.lock();
        inner.tickets.retain(|_, t| t.2 > now);
        inner
            .tickets
            .insert(ticket.into(), (subject.into(), match_id.into(), expires));
        Ok(())
    }

    async fn redeem_ticket(
        &self,
        ticket: &str,
        now: NaiveDateTime,
    ) -> StoreResult<Option<(String, String)>> {
        Ok(self
            .lock()
            .tickets
            .remove(ticket)
            .filter(|t| t.2 > now)
            .map(|t| (t.0, t.1)))
    }

    async fn insert_game(&self, game: &GameRecord) -> StoreResult<()> {
        let mut inner = self.lock();
        if inner.games.contains_key(&game.id) {
            return Err(StoreError::Conflict);
        }
        inner.games.insert(game.id.clone(), game.clone());
        Ok(())
    }

    async fn update_game(&self, game: &GameRecord) -> StoreResult<u64> {
        let mut inner = self.lock();
        match inner.games.get_mut(&game.id) {
            Some(stored) if stored.version == game.version => {
                let mut next = game.clone();
                next.version = game.version + 1;
                next.created_at = stored.created_at;
                *stored = next;
                Ok(game.version + 1)
            }
            _ => Err(StoreError::Conflict),
        }
    }

    async fn load_game(&self, id: &str) -> StoreResult<Option<GameRecord>> {
        Ok(self.lock().games.get(id).cloned())
    }

    async fn save_match(&self, record: &MatchRecord) -> StoreResult<()> {
        let mut inner = self.lock();
        match inner.matches.get(&record.id) {
            Some(stored) if stored.seq >= record.seq => {}
            _ => {
                inner.matches.insert(record.id.clone(), record.clone());
            }
        }
        Ok(())
    }

    async fn load_match(&self, id: &str) -> StoreResult<Option<MatchRecord>> {
        Ok(self.lock().matches.get(id).cloned())
    }

    async fn live_matches(&self, instance: &str) -> StoreResult<Vec<MatchRecord>> {
        let mut found: Vec<_> = self
            .lock()
            .matches
            .values()
            .filter(|m| {
                m.instance == instance && matches!(m.status.as_str(), "WAITING" | "IN_PROGRESS")
            })
            .cloned()
            .collect();
        found.sort_by_key(|m| m.created_at);
        Ok(found)
    }

    async fn users_due(
        &self,
        today: NaiveDate,
        now: NaiveDateTime,
        limit: u32,
    ) -> StoreResult<Vec<String>> {
        let inner = self.lock();
        let mut due: Vec<String> = inner
            .unscanned(now)
            .into_iter()
            .map(|(subject, _)| subject)
            .filter(|subject| {
                inner
                    .runs
                    .get(subject)
                    .is_none_or(|r| r.last_run_date < today)
            })
            .collect::<HashSet<_>>()
            .into_iter()
            .collect();
        due.sort();
        due.truncate(limit as usize);
        Ok(due)
    }

    async fn claim_run(
        &self,
        subject: &str,
        today: NaiveDate,
        now: NaiveDateTime,
    ) -> StoreResult<bool> {
        let mut inner = self.lock();
        let stale = now - Duration::minutes(STALE_RUN_MINUTES);
        match inner.runs.get_mut(subject) {
            None => {
                inner.runs.insert(
                    subject.to_string(),
                    Run {
                        last_run_date: today,
                        previous_run_date: epoch(),
                        status: "RUNNING".into(),
                        started_at: now,
                        puzzles_made: 0,
                    },
                );
                Ok(true)
            }
            Some(run) if run.last_run_date < today => {
                run.previous_run_date = run.last_run_date;
                run.last_run_date = today;
                run.status = "RUNNING".into();
                run.started_at = now;
                Ok(true)
            }
            Some(run) if run.status == "RUNNING" && run.started_at < stale => {
                run.started_at = now;
                Ok(true)
            }
            Some(_) => Ok(false),
        }
    }

    async fn finish_run(
        &self,
        subject: &str,
        outcome: &RunOutcome,
        _now: NaiveDateTime,
    ) -> StoreResult<()> {
        if let Some(run) = self.lock().runs.get_mut(subject) {
            run.status = "DONE".into();
            run.puzzles_made = outcome.puzzles_made;
        }
        Ok(())
    }

    async fn release_run(
        &self,
        subject: &str,
        _message: &str,
        _now: NaiveDateTime,
    ) -> StoreResult<()> {
        if let Some(run) = self.lock().runs.get_mut(subject) {
            run.last_run_date = run.previous_run_date;
            run.status = "FAILED".into();
        }
        Ok(())
    }

    async fn unscanned_sources(
        &self,
        subject: &str,
        now: NaiveDateTime,
        limit: u32,
    ) -> StoreResult<Vec<SourceGame>> {
        let mut found: Vec<SourceGame> = self
            .lock()
            .unscanned(now)
            .into_iter()
            .filter(|(s, _)| s == subject)
            .map(|(_, g)| g)
            .collect();
        found.sort_by_key(|g| std::cmp::Reverse(g.played_at));
        found.truncate(limit as usize);
        Ok(found)
    }

    async fn mark_scanned(
        &self,
        subject: &str,
        kind: &str,
        source_id: &str,
        _found: u32,
        _now: NaiveDateTime,
    ) -> StoreResult<()> {
        self.lock()
            .scans
            .insert((subject.to_string(), kind.to_string(), source_id.to_string()));
        Ok(())
    }

    async fn insert_puzzles(&self, puzzles: &[PuzzleRecord]) -> StoreResult<u32> {
        let mut inner = self.lock();
        let mut stored = 0;
        for p in puzzles {
            let duplicate = inner.puzzles.iter().any(|q| {
                q.subject == p.subject
                    && q.source_kind == p.source_kind
                    && q.source_id == p.source_id
                    && q.ply == p.ply
            });
            if !duplicate {
                inner.puzzles.push(p.clone());
                stored += 1;
            }
        }
        Ok(stored)
    }

    async fn next_puzzle(&self, subject: &str) -> StoreResult<Option<PuzzleRecord>> {
        let inner = self.lock();
        Ok(inner
            .puzzles
            .iter()
            .filter(|p| p.subject == subject && p.status == "NEW")
            .min_by(|a, b| {
                a.created_for
                    .cmp(&b.created_for)
                    .then(severity_rank(&a.kind).cmp(&severity_rank(&b.kind)))
                    .then(b.loss_cp.cmp(&a.loss_cp))
                    .then(a.created_at.cmp(&b.created_at))
            })
            .cloned())
    }

    async fn get_puzzle(&self, id: &str) -> StoreResult<Option<PuzzleRecord>> {
        Ok(self.lock().puzzles.iter().find(|p| p.id == id).cloned())
    }

    async fn save_puzzle_progress(
        &self,
        id: &str,
        status: &str,
        attempts: u32,
        solved_at: Option<NaiveDateTime>,
    ) -> StoreResult<()> {
        if let Some(p) = self.lock().puzzles.iter_mut().find(|p| p.id == id) {
            p.status = status.to_string();
            p.attempts = attempts;
            p.solved_at = solved_at;
        }
        Ok(())
    }

    async fn list_puzzles(
        &self,
        subject: &str,
        status: Option<&str>,
        limit: u32,
    ) -> StoreResult<Vec<PuzzleRecord>> {
        let mut found: Vec<PuzzleRecord> = self
            .lock()
            .puzzles
            .iter()
            .filter(|p| p.subject == subject && status.is_none_or(|s| p.status == s))
            .cloned()
            .collect();
        found.sort_by(|a, b| {
            b.created_for
                .cmp(&a.created_for)
                .then(b.created_at.cmp(&a.created_at))
        });
        found.truncate(limit as usize);
        Ok(found)
    }

    async fn puzzle_summary(&self, subject: &str) -> StoreResult<PuzzleSummary> {
        let inner = self.lock();
        let count = |status: &str| {
            inner
                .puzzles
                .iter()
                .filter(|p| p.subject == subject && p.status == status)
                .count() as u32
        };
        // A person whose only run was handed back has never had one, the same as in MySQL.
        let run = inner
            .runs
            .get(subject)
            .filter(|r| r.last_run_date > epoch());
        Ok(PuzzleSummary {
            new: count("NEW"),
            solved: count("SOLVED"),
            gave_up: count("GAVE_UP"),
            last_run_date: run.map(|r| r.last_run_date),
            last_run_status: run.map(|r| r.status.clone()),
            last_run_puzzles: run.map(|r| r.puzzles_made),
        })
    }

    async fn load_settings(&self, subject: &str) -> StoreResult<Option<SettingsRecord>> {
        Ok(self.lock().settings.get(subject).cloned())
    }

    async fn save_settings(&self, record: &SettingsRecord) -> StoreResult<()> {
        self.lock()
            .settings
            .insert(record.subject.clone(), record.clone());
        Ok(())
    }
}
