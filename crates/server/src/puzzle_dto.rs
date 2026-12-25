//! The JSON of puzzles. A puzzle never carries its answer: that only appears in a [`RevealView`], once the puzzle is solved
//! or given up, so a client cannot show the answer early even by accident.

use chess_core::Position;
use chrono::NaiveDateTime;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::dto::{ColorDto, Validate};
use crate::store::convert::parse_color;
use crate::store::{PuzzleRecord, PuzzleSummary};

#[derive(Debug, Clone, Copy, Serialize, ToSchema)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum PuzzleKindDto {
    /// A forced mate was there, and the move played let it go.
    MissedMate,
    /// The move gave away 200 centipawns or more (or walked into a mate).
    Blunder,
    /// The move gave away 100 to 199.
    Mistake,
    /// The move gave away 50 to 99.
    Inaccuracy,
}

impl PuzzleKindDto {
    fn parse(text: &str) -> PuzzleKindDto {
        match text {
            "MISSED_MATE" => PuzzleKindDto::MissedMate,
            "BLUNDER" => PuzzleKindDto::Blunder,
            "MISTAKE" => PuzzleKindDto::Mistake,
            _ => PuzzleKindDto::Inaccuracy,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, ToSchema)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum PuzzleStatusDto {
    /// Not solved yet.
    New,
    Solved,
    /// Closed with the answer shown.
    GaveUp,
}

impl PuzzleStatusDto {
    fn parse(text: &str) -> PuzzleStatusDto {
        match text {
            "SOLVED" => PuzzleStatusDto::Solved,
            "GAVE_UP" => PuzzleStatusDto::GaveUp,
            _ => PuzzleStatusDto::New,
        }
    }
}

/// Where the position came from.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct SourceView {
    /// MATCH (a game against a friend) or GAME (a game against Stockfish).
    #[schema(example = "MATCH")]
    pub kind: String,
    pub id: String,
    /// The number of the half move in that game, from 0.
    pub ply: u32,
}

/// A puzzle to solve. The position has the person to move; their task is to find a better move than the one they played.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PuzzleView {
    pub id: String,
    pub fen: String,
    /// The side to move, which is the person's side.
    pub turn: ColorDto,
    /// Every legal move in UCI. Not a hint: any of them may be tried.
    pub legal_moves: Vec<String>,
    pub kind: PuzzleKindDto,
    /// What they played in the game, in SAN.
    pub played_san: String,
    pub played_uci: String,
    /// The day the game was played, `YYYY-MM-DD`.
    pub game_date: String,
    pub source: SourceView,
    pub attempts: u32,
    pub status: PuzzleStatusDto,
    /// After two wrong tries: the square of the piece to move.
    pub hint_from: Option<String>,
}

impl PuzzleView {
    pub fn of(p: &PuzzleRecord) -> PuzzleView {
        let legal_moves = Position::from_fen(&p.fen)
            .ok()
            .and_then(|pos| pos.legal_moves().map(<[String]>::to_vec).ok())
            .unwrap_or_default();
        PuzzleView {
            id: p.id.clone(),
            fen: p.fen.clone(),
            turn: parse_color(&p.side).map_or(ColorDto::White, ColorDto::from),
            legal_moves,
            kind: PuzzleKindDto::parse(&p.kind),
            played_san: p.played_san.clone(),
            played_uci: p.played_uci.clone(),
            game_date: p.game_date.to_string(),
            source: SourceView {
                kind: p.source_kind.clone(),
                id: p.source_id.clone(),
                ply: p.ply,
            },
            attempts: p.attempts,
            status: PuzzleStatusDto::parse(&p.status),
            hint_from: (p.status == "NEW" && p.attempts >= 2)
                .then(|| p.solution_uci.chars().take(2).collect()),
        }
    }
}

/// The answer, and what the move played cost.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RevealView {
    pub solution_uci: String,
    pub solution_san: String,
    /// Every move that solves it: the best, and any about as good.
    pub accepted_uci: Vec<String>,
    /// The engine's best line from here, in SAN.
    pub line_san: Vec<String>,
    /// The position after the answer is played, so a board can show it without knowing any rules.
    pub solution_fen_after: String,
    /// Centipawns the move played gave away.
    pub loss_cp: i32,
}

impl RevealView {
    pub fn of(p: &PuzzleRecord) -> RevealView {
        RevealView {
            solution_uci: p.solution_uci.clone(),
            solution_san: p.solution_san.clone(),
            accepted_uci: p.accepted.clone(),
            line_san: p.line_san.clone(),
            solution_fen_after: Position::from_fen(&p.fen)
                .and_then(|pos| pos.play(&p.solution_uci))
                .map(|played| played.after.fen())
                .unwrap_or_else(|_| p.fen.clone()),
            loss_cp: p.loss_cp,
        }
    }
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AttemptRequest {
    /// The move to try, in UCI: e2e4, or e7e8q for a promotion.
    #[schema(example = "f3g5")]
    pub uci: Option<String>,
}

impl Validate for AttemptRequest {
    fn validate(&self) -> Vec<String> {
        let mut out = Vec::new();
        if self.uci.as_deref().is_none_or(|v| v.trim().is_empty()) {
            out.push("uci: must not be blank".to_string());
        }
        out
    }
}

/// What a try came to.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AttemptView {
    /// Did the move solve the puzzle?
    pub correct: bool,
    pub attempts: u32,
    pub status: PuzzleStatusDto,
    /// After two wrong tries: the square of the piece to move.
    pub hint_from: Option<String>,
    /// The answer. Only present once the puzzle is solved.
    pub reveal: Option<RevealView>,
}

/// A puzzle given up on: the answer is shown.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct GiveUpView {
    pub puzzle: PuzzleView,
    pub reveal: RevealView,
}

/// One line of a person's puzzle history.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PuzzleListItem {
    pub id: String,
    pub kind: PuzzleKindDto,
    pub status: PuzzleStatusDto,
    pub played_san: String,
    pub game_date: String,
    /// The day's run that made it, `YYYY-MM-DD`.
    pub created_for: String,
    pub attempts: u32,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct PuzzleListView {
    pub puzzles: Vec<PuzzleListItem>,
}

impl PuzzleListView {
    pub fn of(puzzles: &[PuzzleRecord]) -> PuzzleListView {
        PuzzleListView {
            puzzles: puzzles
                .iter()
                .map(|p| PuzzleListItem {
                    id: p.id.clone(),
                    kind: PuzzleKindDto::parse(&p.kind),
                    status: PuzzleStatusDto::parse(&p.status),
                    played_san: p.played_san.clone(),
                    game_date: p.game_date.to_string(),
                    created_for: p.created_for.to_string(),
                    attempts: p.attempts,
                })
                .collect(),
        }
    }
}

/// Where a person stands with their puzzles and when the next ones come.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PuzzleStatusView {
    /// Waiting to be solved.
    pub new: u32,
    pub solved: u32,
    pub gave_up: u32,
    /// The day of the last run that made puzzles for this person, `YYYY-MM-DD`. Null if there has been none.
    pub last_run_date: Option<String>,
    /// DONE, RUNNING or FAILED.
    pub last_run_status: Option<String>,
    pub last_run_puzzles: Option<u32>,
    /// The most puzzles one day's run makes.
    pub daily_limit: u32,
    /// The earliest the next daily run can start, in UTC.
    pub next_run_after: String,
}

impl PuzzleStatusView {
    pub fn of(
        s: &PuzzleSummary,
        daily_limit: u32,
        next_run_after: NaiveDateTime,
    ) -> PuzzleStatusView {
        PuzzleStatusView {
            new: s.new,
            solved: s.solved,
            gave_up: s.gave_up,
            last_run_date: s.last_run_date.map(|d| d.to_string()),
            last_run_status: s.last_run_status.clone(),
            last_run_puzzles: s.last_run_puzzles,
            daily_limit,
            next_run_after: format!("{}Z", next_run_after.format("%Y-%m-%dT%H:%M:%S")),
        }
    }
}
