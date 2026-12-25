//! The JSON of two-player matches.
//!
//! A [`MatchView`] carries the same fields as a game (`fen`, `turn`, `legalMoves`, `history` with a position after every
//! move, `result`, `check`, ...), so a client that can draw a game can draw a match. On top of that it says who the
//! players are, what the clocks show, and what a player may do about an opponent who has gone.

use chess_core::{Color, Position};
use serde::{Deserialize, Serialize};
use tokio::time::Instant;
use utoipa::ToSchema;

use crate::dto::{
    ColorDto, HistoryEntry, LineView, MoveEvaluationView, ResultView, ReviewView, Validate,
};
use crate::matches::{MatchSnapshot, MatchStatus, Seat, TimeControl};

// ---------------------------------------------------------------------- requests

/// Which side the person who makes the match plays.
#[derive(Debug, Clone, Copy, Deserialize, ToSchema)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum MatchColorDto {
    White,
    Black,
    Random,
}

/// How much time each player has.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TimeControlRequest {
    /// What each clock starts with, in seconds.
    #[schema(example = 300)]
    pub initial_seconds: Option<i64>,
    /// Seconds added to a player's clock after each of their moves. Default 0.
    #[schema(example = 3)]
    pub increment_seconds: Option<i64>,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CreateMatchRequest {
    /// Leave out or null for an untimed match.
    pub time_control: Option<TimeControlRequest>,
    /// The side you play. Default RANDOM.
    pub color: Option<MatchColorDto>,
}

impl Validate for CreateMatchRequest {
    fn validate(&self) -> Vec<String> {
        let mut out = Vec::new();
        if let Some(tc) = &self.time_control
            && tc.initial_seconds.is_none()
        {
            out.push("timeControl.initialSeconds: must not be null".to_string());
        }
        out
    }
}

// ---------------------------------------------------------------------- views

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum MatchStatusDto {
    /// One player is waiting for the other to open the invitation.
    Waiting,
    InProgress,
    /// Ended with a result.
    Finished,
    /// Ended without one: withdrawn, never started, or nobody moved.
    Aborted,
}

impl From<MatchStatus> for MatchStatusDto {
    fn from(s: MatchStatus) -> Self {
        match s {
            MatchStatus::Waiting => MatchStatusDto::Waiting,
            MatchStatus::InProgress => MatchStatusDto::InProgress,
            MatchStatus::Finished => MatchStatusDto::Finished,
            MatchStatus::Aborted => MatchStatusDto::Aborted,
        }
    }
}

#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct TimeControlView {
    pub initial_seconds: u64,
    pub increment_seconds: u64,
}

impl From<TimeControl> for TimeControlView {
    fn from(t: TimeControl) -> Self {
        TimeControlView {
            initial_seconds: t.initial_ms / 1000,
            increment_seconds: t.increment_ms / 1000,
        }
    }
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct SeatView {
    /// The sign-in service's id for the player.
    pub subject: String,
    /// What to call them.
    pub name: String,
}

impl From<&Seat> for SeatView {
    fn from(s: &Seat) -> Self {
        SeatView {
            subject: s.subject.clone(),
            name: s.name.clone(),
        }
    }
}

/// What the clocks show when the message was made. A client counts the running one down itself and replaces its count
/// with the next message it gets: the server's clock is the only one that counts.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ClocksView {
    pub white_millis: u64,
    pub black_millis: u64,
    /// The side whose clock is running. Null before both players have moved, and when the match is over.
    pub running: Option<ColorDto>,
}

/// A two-player match, as one of its players sees it.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct MatchView {
    pub id: String,
    /// Always MATCH.
    pub mode: String,
    pub status: MatchStatusDto,
    /// Null for an untimed match.
    pub time_control: Option<TimeControlView>,
    pub white: Option<SeatView>,
    pub black: Option<SeatView>,
    /// Null for an untimed match.
    pub clocks: Option<ClocksView>,
    pub fen: String,
    pub turn: ColorDto,
    /// Legal moves for the side to move, in UCI. Empty unless the match is in progress.
    pub legal_moves: Vec<String>,
    pub history: Vec<HistoryEntry>,
    pub result: Option<ResultView>,
    /// The side that offered a draw which is still open, or null.
    pub draw_offer: Option<ColorDto>,
    /// The side the person looking at this plays.
    pub human_color: ColorDto,
    /// Whether the opponent has a live connection.
    pub opponent_connected: bool,
    /// True when the opponent has been gone long enough that this player may claim the win.
    pub can_claim_abandon: bool,
    pub abandon_grace_seconds: u64,
    pub check: bool,
    pub check_square: Option<String>,
    pub start_fen: String,
    // The fields below exist so a game board can draw a match unchanged. A match has none of them.
    pub reasons: Vec<String>,
    pub lines: Vec<LineView>,
    pub last_evaluation: Option<MoveEvaluationView>,
    pub skill_level: Option<u8>,
    pub review: Option<ReviewView>,
}

impl MatchView {
    /// The match as `viewer` sees it, at time `now`.
    pub fn of(snapshot: &MatchSnapshot, viewer: Color, now: Instant) -> MatchView {
        let position = Position::from_fen(&snapshot.fen).expect("a stored position is valid FEN");
        let playing = snapshot.status == MatchStatus::InProgress;
        let history = snapshot
            .history
            .iter()
            .enumerate()
            .map(|(i, p)| HistoryEntry {
                uci: p.uci.clone(),
                san: p.san.clone(),
                classification: None,
                color: if i % 2 == 0 {
                    ColorDto::White
                } else {
                    ColorDto::Black
                },
                move_number: (i / 2 + 1) as u32,
                fen: p.fen_after.clone(),
                centipawn_loss: None,
                best_move_san: None,
            })
            .collect();
        MatchView {
            id: snapshot.id.clone(),
            mode: "MATCH".to_string(),
            status: snapshot.status.into(),
            time_control: snapshot.time_control.map(TimeControlView::from),
            white: snapshot.white.as_ref().map(SeatView::from),
            black: snapshot.black.as_ref().map(SeatView::from),
            clocks: snapshot.time_control.map(|_| ClocksView {
                white_millis: snapshot.clock_at(Color::White, now).unwrap_or(0),
                black_millis: snapshot.clock_at(Color::Black, now).unwrap_or(0),
                running: snapshot.running.map(ColorDto::from),
            }),
            fen: snapshot.fen.clone(),
            turn: position.turn().into(),
            legal_moves: if playing {
                position
                    .legal_moves()
                    .map(<[String]>::to_vec)
                    .unwrap_or_default()
            } else {
                Vec::new()
            },
            history,
            result: snapshot.result.map(ResultView::from),
            draw_offer: snapshot.draw_offer.map(ColorDto::from),
            human_color: viewer.into(),
            opponent_connected: snapshot.is_connected(viewer.opposite()),
            can_claim_abandon: snapshot.can_claim(viewer),
            abandon_grace_seconds: snapshot.abandon_grace_seconds,
            check: playing && position.is_check().unwrap_or(false),
            check_square: if playing {
                position.check_square().ok().flatten()
            } else {
                None
            },
            start_fen: snapshot.start_fen.clone(),
            reasons: Vec::new(),
            lines: Vec::new(),
            last_evaluation: None,
            skill_level: None,
            review: None,
        }
    }
}

/// A one-use pass for opening a match's WebSocket. Browsers cannot put a token in the headers of a WebSocket, so the
/// page asks for this (signed in, as for any request) and puts it in the address.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct TicketView {
    pub ticket: String,
    pub expires_in_seconds: u64,
}
