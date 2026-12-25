//! Where everything is kept.
//!
//! The server keeps games and matches in memory while they are in use, but MySQL is the record: every change is written
//! to it, a game that is not in memory is read back from it, and a live match is rebuilt from it after a restart.
//!
//! [`Store`] is what the rest of the server needs, in the server's own terms. There are two implementations:
//!
//! * [`MySqlStore`]: the real one.
//! * [`MemoryStore`]: the same behaviour in a few hash maps. Used when no database is configured (a quick local run) and
//!   by most tests. One shared test suite (`tests/store.rs`) runs against both, so they cannot drift apart.
//!
//! Records are plain data with no behaviour. Turning them into games and matches, and back, lives next to those types.

pub mod convert;
mod memory;
mod mysql;
mod records;

use async_trait::async_trait;
use chrono::{NaiveDate, NaiveDateTime};

pub use memory::MemoryStore;
pub use mysql::{DatabaseSettings, MySqlStore};
pub use records::*;

/// Why a read or write did not happen.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum StoreError {
    /// Someone else changed the thing since it was read. Reload it.
    #[error("it was changed somewhere else")]
    Conflict,
    /// The database could not be reached or refused the call.
    #[error("the database is not available: {0}")]
    Unavailable(String),
    /// What is stored cannot be understood. A bug or a hand edit.
    #[error("stored data is not valid: {0}")]
    Corrupt(String),
}

pub type StoreResult<T> = Result<T, StoreError>;

/// A person is only looked at for puzzles when they have a game of at least this many half moves.
pub const MIN_SCANNED_PLIES: u32 = 8;
/// Games not touched for this long count as finished, for the puzzle job (a game against Stockfish has no end of its own).
pub const GAME_IDLE_MINUTES: i64 = 30;
/// Games older than this are not looked at for puzzles.
pub const SCAN_WINDOW_DAYS: i64 = 30;
/// A run that says RUNNING for this long is taken to have died, and may be started again.
pub const STALE_RUN_MINUTES: i64 = 120;

#[async_trait]
pub trait Store: Send + Sync {
    /// Is the database there? Used by the health check.
    async fn ping(&self) -> StoreResult<()>;

    // ------------------------------------------------------------------ games

    async fn insert_game(&self, game: &GameRecord) -> StoreResult<()>;

    /// Writes the game if the stored copy still has `game.version`, and makes the stored version one higher. Returns the
    /// new version. [`StoreError::Conflict`] if someone else wrote in between, or the game is gone.
    async fn update_game(&self, game: &GameRecord) -> StoreResult<u64>;

    async fn load_game(&self, id: &str) -> StoreResult<Option<GameRecord>>;

    // ------------------------------------------------------------------ matches

    /// Writes the match, unless the stored copy is newer (`seq`). Writes can arrive late, never out of date.
    async fn save_match(&self, record: &MatchRecord) -> StoreResult<()>;

    async fn load_match(&self, id: &str) -> StoreResult<Option<MatchRecord>>;

    /// The matches this server instance should be running: waiting or in progress.
    async fn live_matches(&self, instance: &str) -> StoreResult<Vec<MatchRecord>>;

    // ------------------------------------------------------------------ puzzles

    /// People who have a game nobody has looked at for puzzles, and have not had their run for `today`.
    async fn users_due(
        &self,
        today: NaiveDate,
        now: NaiveDateTime,
        limit: u32,
    ) -> StoreResult<Vec<String>>;

    /// Claims `today` for this person. True for exactly one caller, however many ask at once: the rule that a person's
    /// puzzles are made once a day lives here, in one conditional write.
    async fn claim_run(
        &self,
        subject: &str,
        today: NaiveDate,
        now: NaiveDateTime,
    ) -> StoreResult<bool>;

    /// Records how a claimed run ended.
    async fn finish_run(
        &self,
        subject: &str,
        outcome: &RunOutcome,
        now: NaiveDateTime,
    ) -> StoreResult<()>;

    /// Gives the day back (the engine was down, say), so the next tick may try again.
    async fn release_run(
        &self,
        subject: &str,
        message: &str,
        now: NaiveDateTime,
    ) -> StoreResult<()>;

    /// Games of this person that have not been looked at, newest first.
    async fn unscanned_sources(
        &self,
        subject: &str,
        now: NaiveDateTime,
        limit: u32,
    ) -> StoreResult<Vec<SourceGame>>;

    async fn mark_scanned(
        &self,
        subject: &str,
        kind: &str,
        source_id: &str,
        found: u32,
        now: NaiveDateTime,
    ) -> StoreResult<()>;

    /// Stores new puzzles. A puzzle for a move the person already has one for is skipped. Returns how many were stored.
    async fn insert_puzzles(&self, puzzles: &[PuzzleRecord]) -> StoreResult<u32>;

    /// The person's next unsolved puzzle: oldest day first, the worst mistakes first within a day.
    async fn next_puzzle(&self, subject: &str) -> StoreResult<Option<PuzzleRecord>>;

    async fn get_puzzle(&self, id: &str) -> StoreResult<Option<PuzzleRecord>>;

    async fn save_puzzle_progress(
        &self,
        id: &str,
        status: &str,
        attempts: u32,
        solved_at: Option<NaiveDateTime>,
    ) -> StoreResult<()>;

    async fn list_puzzles(
        &self,
        subject: &str,
        status: Option<&str>,
        limit: u32,
    ) -> StoreResult<Vec<PuzzleRecord>>;

    async fn puzzle_summary(&self, subject: &str) -> StoreResult<PuzzleSummary>;

    // ------------------------------------------------------------------ settings

    /// The person's saved settings, or `None` if they have never saved any.
    async fn load_settings(&self, subject: &str) -> StoreResult<Option<SettingsRecord>>;

    /// Saves the person's settings, replacing what was there (the last save wins). All the rows go in together.
    async fn save_settings(&self, record: &SettingsRecord) -> StoreResult<()>;
}

/// How bad a mistake is, for ordering: missed mates first, then the biggest losses.
pub fn severity_rank(kind: &str) -> u8 {
    match kind {
        "MISSED_MATE" => 0,
        "BLUNDER" => 1,
        "MISTAKE" => 2,
        _ => 3,
    }
}

/// Whether the database is answering, as far as this server can tell. Written to by every call that touches the store.
pub struct StoreStatus {
    kind: &'static str,
    failing: std::sync::atomic::AtomicBool,
    last_error: std::sync::Mutex<Option<String>>,
}

impl StoreStatus {
    /// `kind` names what is behind the store, for the health check: `MYSQL` or `MEMORY`.
    pub fn new(kind: &'static str) -> StoreStatus {
        StoreStatus {
            kind,
            failing: std::sync::atomic::AtomicBool::new(false),
            last_error: std::sync::Mutex::new(None),
        }
    }

    pub fn kind(&self) -> &'static str {
        self.kind
    }

    pub fn ok(&self) {
        self.failing
            .store(false, std::sync::atomic::Ordering::Relaxed);
    }

    pub fn failed(&self, message: String) {
        self.failing
            .store(true, std::sync::atomic::Ordering::Relaxed);
        *self.last_error.lock().expect("store status") = Some(message);
    }

    pub fn is_failing(&self) -> bool {
        self.failing.load(std::sync::atomic::Ordering::Relaxed)
    }

    pub fn last_error(&self) -> Option<String> {
        self.last_error.lock().expect("store status").clone()
    }
}
