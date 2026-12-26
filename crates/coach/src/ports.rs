//! What the coach needs from the outside, and the plain data that crosses the boundary.
//!
//! [`EvalSource`] is an engine; [`CoachStore`] is a database. Neither is implemented here.

use async_trait::async_trait;
use chrono::NaiveDateTime;

use crate::analysis::PlyEval;
use crate::summary::GameSummary;

// ---------------------------------------------------------------------- the engine

/// Why a position could not be evaluated.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum EvalError {
    /// The engine is occupied or its queue is full. Nothing is wrong: try again later.
    #[error("the engine is busy: {0}")]
    Busy(String),
    /// The engine is not there (not started, crashed, not installed). Try again later.
    #[error("the engine is not available: {0}")]
    Unavailable(String),
    /// The position itself was refused. Trying again will not help.
    #[error("the position was refused: {0}")]
    Invalid(String),
}

/// Evaluates positions. One search per position, one line.
#[async_trait]
pub trait EvalSource: Send + Sync {
    /// The engine's evaluation of `fen` at `depth`, from White's point of view, and its best move.
    async fn evaluate(&self, fen: &str, depth: u32) -> Result<PlyEval, EvalError>;

    /// What the engine is called, stored with every result so a change of engine can be told apart later.
    fn name(&self) -> String;
}

// ---------------------------------------------------------------------- the database

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum StoreError {
    #[error("the database is not available: {0}")]
    Unavailable(String),
    #[error("stored data is not valid: {0}")]
    Corrupt(String),
}

pub type StoreResult<T> = Result<T, StoreError>;

/// Which games are worth the engine's time. A game is looked at only if all of these hold.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Discovery {
    pub now: NaiveDateTime,
    /// A game that ended longer ago than this is not analysed. Old games say little about how someone plays now.
    pub window_days: i64,
    /// The same for a game the person imported. Longer than `window_days`, because an import is how someone brings a history, and the
    /// statistics look back 90 days.
    pub import_window_days: i64,
    /// Shorter games say nothing (an abandoned opening).
    pub min_plies: u32,
    /// A game against the computer has no end of its own; it counts as finished after this many idle minutes.
    pub idle_minutes: i64,
    /// Games analysed with an older version are not counted as done.
    pub version: u32,
}

/// A game, named.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GameRef {
    /// `MATCH` (two people) or `GAME` (a person against the computer).
    pub kind: String,
    pub id: String,
    pub finished_at: NaiveDateTime,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceMove {
    pub uci: String,
    /// How long the mover thought, when it was measured.
    pub think_ms: Option<u32>,
}

/// Who a person was playing against. Statistics are never mixed across these: a person who mostly beats the weakest computer
/// opponent would look strong, and one who plays the strongest would look weak.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Opponent {
    Human,
    /// The computer at Stockfish skill 0 to 6.
    BotEasy,
    /// Skill 7 to 13.
    BotMid,
    /// Skill 14 to 20.
    BotHard,
    /// The computer, strength not recorded.
    Bot,
    /// A game the person brought from elsewhere. Who they played, and how strong, is not known, so these are never mixed with
    /// any other kind.
    Imported,
}

impl Opponent {
    pub const ALL: [Opponent; 6] = [
        Opponent::Human,
        Opponent::BotEasy,
        Opponent::BotMid,
        Opponent::BotHard,
        Opponent::Bot,
        Opponent::Imported,
    ];

    /// Permanent, stored.
    pub fn code(self) -> u8 {
        match self {
            Opponent::Human => 1,
            Opponent::BotEasy => 2,
            Opponent::BotMid => 3,
            Opponent::BotHard => 4,
            Opponent::Bot => 5,
            Opponent::Imported => 6,
        }
    }

    pub fn from_code(code: u8) -> Option<Opponent> {
        Opponent::ALL.into_iter().find(|o| o.code() == code)
    }

    pub fn key(self) -> &'static str {
        match self {
            Opponent::Human => "HUMAN",
            Opponent::BotEasy => "BOT_EASY",
            Opponent::BotMid => "BOT_MID",
            Opponent::BotHard => "BOT_HARD",
            Opponent::Bot => "BOT",
            Opponent::Imported => "IMPORTED",
        }
    }

    pub fn from_key(key: &str) -> Option<Opponent> {
        let key = key.to_ascii_uppercase();
        Opponent::ALL.into_iter().find(|o| o.key() == key)
    }

    pub fn from_skill(level: Option<u8>) -> Opponent {
        match level {
            Some(0..=6) => Opponent::BotEasy,
            Some(7..=13) => Opponent::BotMid,
            Some(_) => Opponent::BotHard,
            None => Opponent::Bot,
        }
    }
}

/// A game a person imported, validated and replayed, ready to keep.
#[derive(Debug, Clone, PartialEq)]
pub struct ImportedGame {
    pub id: String,
    /// Whose game it is: the only person the coach reads it for.
    pub subject: String,
    /// Which side that person played.
    pub white: bool,
    pub white_name: String,
    pub black_name: String,
    pub start_fen: String,
    /// The moves, in UCI, every one of them replayed as legal.
    pub moves: Vec<String>,
    pub result: chess_core::Outcome,
    pub played_at: NaiveDateTime,
    pub imported_at: NaiveDateTime,
    /// What `pgn::fingerprint` made of it: the same game cannot be kept twice by one person.
    pub fingerprint: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportSaved {
    Saved,
    /// This person already has this game.
    Duplicate,
    /// This person already has as many imported games as they may keep.
    QuotaFull,
}

/// An imported game as it is listed, with how far the coach has got with it.
#[derive(Debug, Clone, PartialEq)]
pub struct ImportInfo {
    pub id: String,
    pub played_at: NaiveDateTime,
    pub imported_at: NaiveDateTime,
    pub white_name: String,
    pub black_name: String,
    pub white: bool,
    pub result: chess_core::Outcome,
    pub plies: u32,
    /// `WAITING`, `ANALYSED` or `SKIPPED`.
    pub status: String,
    pub reason: Option<String>,
}

/// An analysed game of one person, with what their own moves gave away, as the list of lessons needs it.
#[derive(Debug, Clone, PartialEq)]
pub struct LessonGame {
    pub kind: String,
    pub id: String,
    pub played_at: NaiveDateTime,
    pub opponent: Opponent,
    pub white: bool,
    pub black: bool,
    /// Their findings only, in ply order.
    pub moves: Vec<LessonMove>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LessonMove {
    pub san: String,
    pub grade: String,
    pub swing: crate::lesson::Swing,
}

/// A finished game as the coach reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GameSource {
    pub kind: String,
    pub id: String,
    pub start_fen: String,
    pub moves: Vec<SourceMove>,
    /// Who played White and Black. `None` for the computer.
    pub white: Option<String>,
    pub black: Option<String>,
    pub played_at: NaiveDateTime,
    /// Who the people in it were playing: another person, or the computer at some strength.
    pub opponent: Opponent,
    /// How it ended, when that was recorded. A game against the computer that ended on the board has none recorded: the final
    /// position says.
    pub result: Option<chess_core::Outcome>,
}

/// What analysing a game left behind.
#[derive(Debug, Clone, PartialEq)]
pub struct AnalysisRecord {
    pub source_kind: String,
    pub source_id: String,
    pub version: u32,
    /// `DONE`, or `SKIPPED` when the game could not or should not be analysed (`reason` says why).
    pub status: String,
    pub reason: Option<String>,
    pub depth: u32,
    pub engine: String,
    pub plies: u32,
    pub white: Option<String>,
    pub black: Option<String>,
    pub played_at: NaiveDateTime,
    /// One evaluation per position, from the start position to the one reached. Empty when skipped.
    pub evals: Vec<PlyEval>,
    pub summary: Option<GameSummary>,
    pub analysed_at: NaiveDateTime,
}

/// What classifying a game left behind: its findings and opening features, stamped with the classifier version so a change of
/// rules is noticed and the game is classified again from its stored evaluations.
#[derive(Debug, Clone, PartialEq)]
pub struct Classification {
    pub source_kind: String,
    pub source_id: String,
    /// The analysis version whose evaluations this was made from.
    pub version: u32,
    pub classifier: u32,
    pub played_at: NaiveDateTime,
    pub classified_at: NaiveDateTime,
    pub features: Option<crate::classify::GameFeatures>,
    /// Who the people in the game were playing, so a finding can be told apart by opponent type later.
    pub opponent: Opponent,
    pub findings: Vec<crate::classify::Finding>,
    /// Per person, category and context: how often a chance came up and how often it was missed. The weakness statistics are
    /// computed from these alone, never by looking at moves again.
    pub counters: Vec<crate::counters::Counter>,
    /// One per person in the game: how they played it, for the style statistics.
    pub styles: Vec<crate::style::GameStyle>,
}

/// One game's counter, as read back for a person's statistics.
#[derive(Debug, Clone, PartialEq)]
pub struct CounterRow {
    pub source_kind: String,
    pub source_id: String,
    pub played_on: NaiveDateTime,
    pub category: crate::counters::Category,
    pub opponent: Opponent,
    pub phase: crate::summary::Phase,
    pub opportunities: u32,
    pub failures: u32,
    pub loss_sum: f64,
}

/// What everyone else's counters add up to for one category, opponent type and phase: the reference a person is compared with.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PeerTotal {
    pub category: crate::counters::Category,
    pub opponent: Opponent,
    pub phase: crate::summary::Phase,
    /// How many other people have at least the minimum number of opportunities in this cell.
    pub people: u32,
    pub opportunities: u64,
    pub failures: u64,
}

/// A finding pointed at as an example of a weakness.
#[derive(Debug, Clone, PartialEq)]
pub struct Example {
    pub source_kind: String,
    pub source_id: String,
    pub ply: u32,
    pub san: String,
    pub best_san: Option<String>,
    pub grade: String,
    pub cp_loss: i32,
    pub played_at: NaiveDateTime,
}

pub const DONE: &str = "DONE";
pub const SKIPPED: &str = "SKIPPED";

/// A job to put in the queue. `dedupe_key` makes putting it in twice harmless.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewJob {
    pub kind: String,
    pub dedupe_key: String,
    pub source_kind: String,
    pub source_id: String,
    /// 0 first. See [`crate::job::priority_for`].
    pub priority: u8,
    pub run_after: NaiveDateTime,
    pub now: NaiveDateTime,
}

/// A job somebody has taken.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Job {
    pub id: u64,
    pub kind: String,
    pub dedupe_key: String,
    pub source_kind: String,
    pub source_id: String,
    pub priority: u8,
    /// How many times it has been taken, this time included.
    pub attempts: u32,
    /// What an earlier attempt had got through, as the worker wrote it. `None` the first time.
    pub checkpoint: Option<String>,
}

/// The state of the queue, for the health check and the logs.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct QueueStats {
    pub waiting: u32,
    pub running: u32,
    pub retrying: u32,
    pub dead: u32,
    /// How long the oldest waiting job has waited, in seconds.
    pub oldest_wait_seconds: u64,
}

/// What the coach can tell one person about its progress.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CoachStatus {
    /// Games of theirs that have been analysed.
    pub analysed: u32,
    /// Games of theirs that were skipped for a reason (too short, unreadable).
    pub skipped: u32,
    /// Recent finished games of theirs still waiting for the engine.
    pub waiting: u32,
    pub last_analysed_at: Option<NaiveDateTime>,
}

#[async_trait]
pub trait CoachStore: Send + Sync {
    /// Finished games worth analysing that have no analysis and no job yet, newest first. Everyone's, not one person's.
    async fn discover(&self, q: &Discovery, limit: u32) -> StoreResult<Vec<GameRef>>;

    /// How many of this person's games [`discover`](Self::discover) would find (no limit).
    async fn count_waiting(&self, q: &Discovery, subject: &str) -> StoreResult<u32>;

    async fn load_source(&self, kind: &str, id: &str) -> StoreResult<Option<GameSource>>;

    /// Puts the job in the queue. False when a job with that `dedupe_key` already exists, whatever became of it.
    async fn enqueue(&self, job: &NewJob) -> StoreResult<bool>;

    /// Takes the most important job that is due: waiting, retrying, or running with a lease that has run out (its worker
    /// died). It becomes this worker's for `lease_seconds`, and its attempt count goes up by one.
    async fn claim_job(
        &self,
        worker: &str,
        now: NaiveDateTime,
        lease_seconds: i64,
    ) -> StoreResult<Option<Job>>;

    /// Records progress and extends the lease. False when the job is no longer this worker's (its lease ran out and
    /// somebody else has it): the worker must stop and write nothing more.
    async fn checkpoint_job(
        &self,
        id: u64,
        worker: &str,
        checkpoint: &str,
        now: NaiveDateTime,
        lease_seconds: i64,
    ) -> StoreResult<bool>;

    async fn finish_job(&self, id: u64, worker: &str, now: NaiveDateTime) -> StoreResult<()>;

    /// Gives the job back to be tried again at `run_after`. With `forgive` the attempt does not count towards the limit:
    /// the job was not at fault (the engine was down), so it must not be given up on for it.
    async fn retry_job(
        &self,
        id: u64,
        worker: &str,
        run_after: NaiveDateTime,
        error: &str,
        now: NaiveDateTime,
        forgive: bool,
    ) -> StoreResult<()>;

    /// Gives up on the job for good (a dead letter). It stays in the table with its last error.
    async fn kill_job(
        &self,
        id: u64,
        worker: &str,
        error: &str,
        now: NaiveDateTime,
    ) -> StoreResult<()>;

    /// Stores the analysis of a game, replacing any earlier one of the same version. Writing it twice leaves one row.
    async fn save_analysis(&self, record: &AnalysisRecord) -> StoreResult<()>;

    /// The analysis of a game made with `version`.
    async fn load_analysis(
        &self,
        kind: &str,
        id: &str,
        version: u32,
    ) -> StoreResult<Option<AnalysisRecord>>;

    /// Stores the findings of a game, replacing any earlier ones for the same analysis version. Writing it twice leaves one set.
    async fn save_classification(&self, c: &Classification) -> StoreResult<()>;

    async fn load_classification(
        &self,
        kind: &str,
        id: &str,
        version: u32,
    ) -> StoreResult<Option<Classification>>;

    /// Games with a finished analysis (of `version`) that have not been classified with `classifier` or newer, oldest analysis first.
    async fn unclassified(
        &self,
        version: u32,
        classifier: u32,
        limit: u32,
    ) -> StoreResult<Vec<(String, String)>>;

    /// Keeps an imported game unless the person has it already or is at `max_total` imported games.
    async fn save_import(&self, game: &ImportedGame, max_total: u32) -> StoreResult<ImportSaved>;

    /// A person's imported games, newest first, with how far the coach has got with each (analysis `version`).
    async fn list_imports(
        &self,
        subject: &str,
        version: u32,
        limit: u32,
    ) -> StoreResult<Vec<ImportInfo>>;

    /// A person's analysed and classified games of analysis `version`, newest first.
    async fn lesson_games(
        &self,
        subject: &str,
        version: u32,
        limit: u32,
    ) -> StoreResult<Vec<LessonGame>>;

    /// Removes an imported game and everything derived from it: its analysis, findings, counters, style row and any waiting job.
    /// `false` when the person has no such game.
    async fn delete_import(&self, subject: &str, id: &str) -> StoreResult<bool>;

    /// Keeps a plan and its items unless the person already has a plan for that week. `false` when they do (nothing is changed).
    async fn save_plan(&self, plan: &crate::plan::Plan) -> StoreResult<bool>;

    /// The person's plan for the week starting `week`, with its items.
    async fn plan_of(
        &self,
        subject: &str,
        week: chrono::NaiveDate,
    ) -> StoreResult<Option<crate::plan::Plan>>;

    /// The person's plans for weeks before `week`, newest first.
    async fn plans_before(
        &self,
        subject: &str,
        week: chrono::NaiveDate,
        limit: u32,
    ) -> StoreResult<Vec<crate::plan::Plan>>;

    /// What kind of item one of the person's plan items is. `None` when they have no such item.
    async fn item_kind(
        &self,
        subject: &str,
        item_id: &str,
    ) -> StoreResult<Option<crate::plan::Kind>>;

    /// Marks one of the person's plan items done or skipped. `false` when they have no such item.
    async fn mark_item(
        &self,
        subject: &str,
        item_id: &str,
        mark: crate::plan::Mark,
        now: NaiveDateTime,
    ) -> StoreResult<bool>;

    /// A person's counters (from analysis `version`) since `since`, one row per game, category and context.
    async fn counters_of(
        &self,
        subject: &str,
        version: u32,
        since: NaiveDateTime,
    ) -> StoreResult<Vec<CounterRow>>;

    /// How a person played each of their games since `since`.
    async fn styles_of(
        &self,
        subject: &str,
        version: u32,
        since: NaiveDateTime,
    ) -> StoreResult<Vec<crate::style::GameStyle>>;

    /// What everyone **but** `exclude` adds up to from `since` to `until`, per category, opponent type and phase, counting only people with at least
    /// `min_opportunities` in that category.
    async fn peer_totals(
        &self,
        exclude: &str,
        version: u32,
        since: NaiveDateTime,
        until: NaiveDateTime,
        min_opportunities: u32,
    ) -> StoreResult<Vec<PeerTotal>>;

    /// The costliest of a person's findings in a category, against one opponent type, since `since`, as examples.
    async fn examples(
        &self,
        subject: &str,
        category: crate::counters::Category,
        opponent: Opponent,
        version: u32,
        since: NaiveDateTime,
        limit: u32,
    ) -> StoreResult<Vec<Example>>;

    async fn status_of(&self, q: &Discovery, subject: &str) -> StoreResult<CoachStatus>;

    async fn queue_stats(&self, now: NaiveDateTime) -> StoreResult<QueueStats>;
}
