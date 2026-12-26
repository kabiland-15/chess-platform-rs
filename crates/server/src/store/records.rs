//! Plain data, as stored. Enums are their API spellings (`WHITE`, `IN_PROGRESS`, ...), so a row reads the same as the JSON.

use chrono::{NaiveDate, NaiveDateTime};
use serde::{Deserialize, Serialize};

/// One half move as stored: the move, its SAN, and a grade if a manual analysis gave it one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MoveRec {
    #[serde(rename = "u")]
    pub uci: String,
    #[serde(rename = "s")]
    pub san: String,
    #[serde(rename = "c", default, skip_serializing_if = "Option::is_none")]
    pub class: Option<String>,
    /// How long the person thought before this move, in milliseconds. Only recorded for a person's own moves, and only from
    /// the time it was introduced on: older games, the computer's moves and moves made after a restart have none.
    #[serde(rename = "t", default, skip_serializing_if = "Option::is_none")]
    pub think_ms: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResultRec {
    /// `WHITE_WIN`, `BLACK_WIN` or `DRAW`.
    pub outcome: String,
    /// `CHECKMATE`, `RESIGNATION`, `TIMEOUT`, ...
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeatRec {
    pub subject: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GameRecord {
    pub id: String,
    pub owner: Option<String>,
    /// `PLAY` or `SANDBOX`.
    pub mode: String,
    pub human_color: String,
    pub skill_level: Option<u8>,
    pub start_fen: String,
    pub fen: String,
    pub moves: Vec<MoveRec>,
    pub result: Option<ResultRec>,
    /// The last manual analysis, as JSON (see `crate::saved`).
    pub analysis: Option<String>,
    /// When the position was reached, so the next move can be timed.
    pub turn_started_at: Option<NaiveDateTime>,
    /// The version this copy was read at (0 for a game that has never been written). A write must match the stored one.
    pub version: u64,
    pub created_at: NaiveDateTime,
    pub updated_at: NaiveDateTime,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MatchRecord {
    pub id: String,
    /// The server instance that runs this match while it is live.
    pub instance: String,
    /// `WAITING`, `IN_PROGRESS`, `FINISHED` or `ABORTED`.
    pub status: String,
    pub initial_ms: Option<u64>,
    pub increment_ms: Option<u64>,
    pub white: Option<SeatRec>,
    pub black: Option<SeatRec>,
    pub start_fen: String,
    pub moves: Vec<MoveRec>,
    pub result: Option<ResultRec>,
    pub white_ms: u64,
    pub black_ms: u64,
    pub running: Option<String>,
    pub draw_offer: Option<String>,
    pub seq: u64,
    pub created_at: NaiveDateTime,
    pub updated_at: NaiveDateTime,
    pub finished_at: Option<NaiveDateTime>,
}

/// A game to look at for puzzles, from one person's side.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceGame {
    /// `MATCH` or `GAME`.
    pub kind: String,
    pub id: String,
    /// The person's side, `WHITE` or `BLACK`.
    pub color: String,
    pub start_fen: String,
    pub moves: Vec<MoveRec>,
    /// When the game ended, or was last touched.
    pub played_at: NaiveDateTime,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PuzzleRecord {
    pub id: String,
    pub subject: String,
    pub source_kind: String,
    pub source_id: String,
    pub ply: u32,
    pub game_date: NaiveDate,
    pub fen: String,
    pub side: String,
    pub played_uci: String,
    pub played_san: String,
    /// `MISSED_MATE`, `BLUNDER`, `MISTAKE` or `INACCURACY`.
    pub kind: String,
    pub loss_cp: i32,
    pub solution_uci: String,
    pub solution_san: String,
    pub accepted: Vec<String>,
    pub line_san: Vec<String>,
    pub depth: u32,
    /// `NEW`, `SOLVED` or `GAVE_UP`.
    pub status: String,
    pub attempts: u32,
    pub created_for: NaiveDate,
    pub created_at: NaiveDateTime,
    pub solved_at: Option<NaiveDateTime>,
}

/// How a day's run for one person ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunOutcome {
    pub games_scanned: u32,
    pub puzzles_made: u32,
    pub message: Option<String>,
}

/// What a person's puzzles and puzzle runs look like.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PuzzleSummary {
    pub new: u32,
    pub solved: u32,
    pub gave_up: u32,
    pub last_run_date: Option<NaiveDate>,
    pub last_run_status: Option<String>,
    pub last_run_puzzles: Option<u32>,
}

/// A person's settings as stored: one row per entity (`BOARD`, `PIECES`, `ON_BOARD`, `MOVEMENT`), each a number made of
/// bits. How the bits are laid out, and why they are stored XOR their defaults, is in `settings.rs`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SettingsRecord {
    pub subject: String,
    pub words: Vec<(String, u32)>,
    /// When the person last saved (the newest of the rows).
    pub updated_at: NaiveDateTime,
}
