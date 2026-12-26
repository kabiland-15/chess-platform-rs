//! Two-player matches: two signed-in people, one board, and (if chosen) a clock for each.
//!
//! A match is a small state machine, [`MatchState`]. It never looks at the real time: every call is told what time it is,
//! so the rules about clocks can be tested without waiting. Around each state machine runs one task, the *actor*, which
//! is the only thing that touches it. Everything that happens to a match (a move, a resignation, a connection opening
//! or closing, a clock running out) goes through that one task, one at a time, so two moves can never race and the
//! server's clock is the only clock. After every change the actor publishes a [`MatchSnapshot`] that anybody watching
//! the match can read.
//!
//! The rules about time, in one place:
//!
//! * Nobody's clock runs until both players have moved once. Each side's first move is free. That gives the players time
//!   to arrive and look at the board, and it stops a clock from burning while the second player is still on the way.
//!   A player who does not make that first move within `first_move` ends the match unplayed.
//! * After that, the clock of the side to move runs. When it moves, the time it used is taken off and the increment is
//!   added.
//! * A clock that reaches zero loses the game, unless the opponent could not have mated anyway (a lone king, or a king
//!   and one minor piece), which is a draw.
//! * A player whose last connection has closed is "gone". After `grace` the opponent may claim the win. The clocks are
//!   not paused while someone is gone.

use std::collections::HashMap;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use chess_core::{ChessError, Color, GameResult, Position, Termination};
use chrono::NaiveDateTime;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::time::Instant;
use uuid::Uuid;

use crate::auth::Principal;
use crate::config::MatchConfig;
use crate::domain::Ply;
#[cfg(any(test, feature = "test-doubles"))]
use crate::store::MemoryStore;
use crate::store::convert::{self, color_name, parse_color};
use crate::store::{MatchRecord, SeatRec, Store, StoreError, StoreStatus};

/// How much time each player has. Both start with `initial_ms`. `increment_ms` is added after each of their moves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TimeControl {
    pub initial_ms: u64,
    pub increment_ms: u64,
}

/// One of the two people at the board.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Seat {
    /// The IAM service's id for the person.
    pub subject: String,
    /// What to call them.
    pub name: String,
}

impl From<&Principal> for Seat {
    fn from(p: &Principal) -> Seat {
        Seat {
            subject: p.subject.clone(),
            name: p.name.clone().unwrap_or_else(|| p.subject.clone()),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MatchStatus {
    /// One player has made the match and is waiting for the other to open the link.
    Waiting,
    InProgress,
    /// Has a result.
    Finished,
    /// Ended without a result: cancelled, never started, or nobody moved.
    Aborted,
}

/// What a player can ask for. Sent over the WebSocket.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// `ply` is how many half moves the player believes have been played. A move for any other number is stale: it was
    /// aimed at a position that is no longer there, so it is refused instead of played.
    Move {
        uci: String,
        ply: usize,
    },
    Resign,
    OfferDraw,
    AcceptDraw,
    DeclineDraw,
    /// Stop the match before it is under way (fewer than two half moves).
    Abort,
    /// The opponent has been gone for the grace period.
    ClaimAbandon,
}

/// Why a request was not carried out. The `code` is for programs, the message for people.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MatchError {
    NotAPlayer,
    NotStarted,
    Over,
    NotYourTurn,
    Stale {
        expected: usize,
    },
    Illegal {
        message: String,
        legal_moves: Vec<String>,
    },
    Full,
    CannotAbort,
    TooEarly,
    NoOffer,
    CannotClaim,
    Internal(String),
}

impl MatchError {
    pub fn code(&self) -> &'static str {
        match self {
            MatchError::NotAPlayer => "NOT_A_PLAYER",
            MatchError::NotStarted => "NOT_STARTED",
            MatchError::Over => "MATCH_OVER",
            MatchError::NotYourTurn => "NOT_YOUR_TURN",
            MatchError::Stale { .. } => "STALE",
            MatchError::Illegal { .. } => "ILLEGAL_MOVE",
            MatchError::Full => "MATCH_FULL",
            MatchError::CannotAbort => "CANNOT_ABORT",
            MatchError::TooEarly => "TOO_EARLY",
            MatchError::NoOffer => "NO_OFFER",
            MatchError::CannotClaim => "CANNOT_CLAIM",
            MatchError::Internal(_) => "INTERNAL",
        }
    }

    pub fn message(&self) -> String {
        match self {
            MatchError::NotAPlayer => "You are not a player in this match.".into(),
            MatchError::NotStarted => "The match has not started: it is waiting for the second player.".into(),
            MatchError::Over => "The match is over.".into(),
            MatchError::NotYourTurn => "It is not your turn.".into(),
            MatchError::Stale { expected } => format!(
                "That move was meant for a different position. {expected} half moves have been played. Reload the position and try again."
            ),
            MatchError::Illegal { message, .. } => message.clone(),
            MatchError::Full => "This match already has two players.".into(),
            MatchError::CannotAbort => {
                "A match can only be aborted before both players have moved. Resign instead.".into()
            }
            MatchError::TooEarly => {
                "Draws can be offered after both players have moved. Abort the match instead.".into()
            }
            MatchError::NoOffer => "Your opponent has not offered a draw.".into(),
            MatchError::CannotClaim => {
                "You cannot claim the win yet: your opponent is connected, or has not been gone long enough.".into()
            }
            MatchError::Internal(why) => format!("Something went wrong inside the server: {why}"),
        }
    }
}

/// The match as everyone watching it sees it. Cheap to hand around, never changes after it is made.
#[derive(Debug, Clone)]
pub struct MatchSnapshot {
    pub id: String,
    pub time_control: Option<TimeControl>,
    pub status: MatchStatus,
    pub white: Option<Seat>,
    pub black: Option<Seat>,
    pub start_fen: String,
    pub fen: String,
    pub history: Vec<Ply>,
    pub result: Option<GameResult>,
    /// Time left on each clock (White, Black) at `taken_at`. Does not move on its own: see [`MatchSnapshot::clock_at`].
    clock_ms: [u64; 2],
    /// The side whose clock is running, if one is.
    pub running: Option<Color>,
    taken_at: Instant,
    /// Who has offered a draw that is still open.
    pub draw_offer: Option<Color>,
    /// Whether each player (White, Black) has a live connection.
    connected: [bool; 2],
    /// Whether each side (White, Black) may claim the win now because the other has been gone long enough.
    can_claim: [bool; 2],
    pub abandon_grace_seconds: u64,
}

impl MatchSnapshot {
    pub fn seat(&self, color: Color) -> Option<&Seat> {
        match color {
            Color::White => self.white.as_ref(),
            Color::Black => self.black.as_ref(),
        }
    }

    /// Which side this person plays, if they are in the match.
    pub fn color_of(&self, subject: &str) -> Option<Color> {
        [Color::White, Color::Black]
            .into_iter()
            .find(|c| self.seat(*c).is_some_and(|s| s.subject == subject))
    }

    /// The time left on a clock `now`: what it was when the snapshot was taken, less the time since, if it is running.
    /// `None` for a match without clocks.
    pub fn clock_at(&self, color: Color, now: Instant) -> Option<u64> {
        self.time_control?;
        let base = self.clock_ms[index(color)];
        Some(if self.running == Some(color) {
            base.saturating_sub(millis_between(self.taken_at, now))
        } else {
            base
        })
    }

    pub fn is_connected(&self, color: Color) -> bool {
        self.connected[index(color)]
    }

    /// May `color` claim the win because the opponent left?
    pub fn can_claim(&self, color: Color) -> bool {
        self.can_claim[index(color)]
    }

    /// The side to move.
    pub fn turn(&self) -> Color {
        turn_after(self.history.len())
    }

    pub fn is_over(&self) -> bool {
        matches!(self.status, MatchStatus::Finished | MatchStatus::Aborted)
    }

    /// How long ago this snapshot was taken.
    pub fn age(&self, now: Instant) -> Duration {
        now.saturating_duration_since(self.taken_at)
    }
}

/// How long things are allowed to take.
#[derive(Debug, Clone, Copy)]
pub struct Timing {
    pub first_move: Duration,
    pub waiting: Duration,
    pub grace: Duration,
}

impl From<&MatchConfig> for Timing {
    fn from(c: &MatchConfig) -> Timing {
        Timing {
            first_move: Duration::from_secs(c.first_move_seconds),
            waiting: Duration::from_secs(c.waiting_seconds),
            grace: Duration::from_secs(c.abandon_grace_seconds),
        }
    }
}

fn index(color: Color) -> usize {
    match color {
        Color::White => 0,
        Color::Black => 1,
    }
}

/// Matches start from the standard position, so the side to move follows from how many half moves have been played.
fn turn_after(plies: usize) -> Color {
    if plies.is_multiple_of(2) {
        Color::White
    } else {
        Color::Black
    }
}

fn millis_between(earlier: Instant, later: Instant) -> u64 {
    later.saturating_duration_since(earlier).as_millis() as u64
}

fn ply_of(outcome: &chess_core::MoveOutcome) -> Ply {
    Ply {
        uci: outcome.uci.clone(),
        san: outcome.san.clone(),
        fen_before: outcome.before.fen(),
        fen_after: outcome.after.fen(),
        classification: None,
        think_ms: None,
    }
}

// ---------------------------------------------------------------------- the state machine

/// A match and its rules. Not shared: the actor owns it.
pub struct MatchState {
    id: String,
    time_control: Option<TimeControl>,
    timing: Timing,
    status: MatchStatus,
    seats: [Option<Seat>; 2],
    start_fen: String,
    fen: String,
    history: Vec<Ply>,
    result: Option<GameResult>,
    /// Time left on each clock as of `running_since` (or now, if the clock is not running).
    clock_ms: [u64; 2],
    running_since: Option<Instant>,
    /// When the side to move was given the move. Used for the first-move deadline.
    turn_started: Instant,
    created_at: Instant,
    draw_offer: Option<Color>,
    /// Open connections per player.
    connections: [u32; 2],
    gone_since: [Option<Instant>; 2],
    /// When the match was made and when it ended, on the wall clock. Only used to write the record: no rule looks at them.
    created_wall: NaiveDateTime,
    finished_wall: Option<NaiveDateTime>,
}

impl MatchState {
    /// A new match with one player seated, waiting for the other.
    pub fn new(
        id: String,
        creator: &Principal,
        creator_color: Color,
        time_control: Option<TimeControl>,
        timing: Timing,
        now: Instant,
    ) -> MatchState {
        let start = Position::start().fen();
        let mut seats = [None, None];
        seats[index(creator_color)] = Some(Seat::from(creator));
        let initial = time_control.map_or(0, |t| t.initial_ms);
        MatchState {
            id,
            time_control,
            timing,
            status: MatchStatus::Waiting,
            seats,
            fen: start.clone(),
            start_fen: start,
            history: Vec::new(),
            result: None,
            clock_ms: [initial, initial],
            running_since: None,
            turn_started: now,
            created_at: now,
            draw_offer: None,
            connections: [0, 0],
            gone_since: [None, None],
            created_wall: chrono::Utc::now().naive_utc(),
            finished_wall: None,
        }
    }

    pub fn status(&self) -> MatchStatus {
        self.status
    }

    fn turn(&self) -> Color {
        turn_after(self.history.len())
    }

    fn color_of(&self, subject: &str) -> Option<Color> {
        [Color::White, Color::Black].into_iter().find(|c| {
            self.seats[index(*c)]
                .as_ref()
                .is_some_and(|s| s.subject == subject)
        })
    }

    fn remaining(&self, color: Color, now: Instant) -> u64 {
        let base = self.clock_ms[index(color)];
        match self.running_since {
            Some(since) if self.turn() == color => base.saturating_sub(millis_between(since, now)),
            _ => base,
        }
    }

    fn finish(&mut self, result: GameResult) {
        self.status = MatchStatus::Finished;
        self.result = Some(result);
        self.running_since = None;
        self.draw_offer = None;
    }

    fn abort(&mut self) {
        self.status = MatchStatus::Aborted;
        self.running_since = None;
        self.draw_offer = None;
    }

    // ---------------------------------------------------------------- people

    /// The second player takes the open seat, and the match begins. The person who made the match, or who is already
    /// seated, may "join" again: nothing changes.
    pub fn join(&mut self, who: &Principal, now: Instant) -> Result<(), MatchError> {
        self.tick(now);
        if self.color_of(&who.subject).is_some() {
            return Ok(());
        }
        if self.status != MatchStatus::Waiting {
            return Err(if self.is_over() {
                MatchError::Over
            } else {
                MatchError::Full
            });
        }
        let open = if self.seats[0].is_none() {
            Color::White
        } else {
            Color::Black
        };
        self.seats[index(open)] = Some(Seat::from(who));
        self.status = MatchStatus::InProgress;
        self.turn_started = now;
        Ok(())
    }

    fn is_over(&self) -> bool {
        matches!(self.status, MatchStatus::Finished | MatchStatus::Aborted)
    }

    /// A WebSocket opened for this person.
    pub fn attach(&mut self, subject: &str, now: Instant) -> Result<(), MatchError> {
        self.tick(now);
        let color = self.color_of(subject).ok_or(MatchError::NotAPlayer)?;
        self.connections[index(color)] += 1;
        self.gone_since[index(color)] = None;
        Ok(())
    }

    /// A WebSocket closed. When it was the person's last, they are "gone" from this moment.
    pub fn detach(&mut self, subject: &str, now: Instant) {
        self.tick(now);
        let Some(color) = self.color_of(subject) else {
            return;
        };
        let i = index(color);
        self.connections[i] = self.connections[i].saturating_sub(1);
        if self.connections[i] == 0 && self.status == MatchStatus::InProgress {
            self.gone_since[i] = Some(now);
        }
    }

    // ---------------------------------------------------------------- what players do

    pub fn apply(&mut self, subject: &str, action: Action, now: Instant) -> Result<(), MatchError> {
        self.tick(now);
        let me = self.color_of(subject).ok_or(MatchError::NotAPlayer)?;
        match self.status {
            MatchStatus::Finished | MatchStatus::Aborted => return Err(MatchError::Over),
            MatchStatus::Waiting => {
                // Only the person who made the match is there, and all they can do is withdraw it.
                return if action == Action::Abort {
                    self.abort();
                    Ok(())
                } else {
                    Err(MatchError::NotStarted)
                };
            }
            MatchStatus::InProgress => {}
        }
        let opponent = me.opposite();
        match action {
            Action::Move { uci, ply } => self.play(me, &uci, ply, now),
            Action::Resign => {
                self.finish(GameResult::win_for(opponent, Termination::Resignation));
                Ok(())
            }
            Action::Abort => {
                if self.history.len() >= 2 {
                    return Err(MatchError::CannotAbort);
                }
                self.abort();
                Ok(())
            }
            Action::OfferDraw => {
                if self.history.len() < 2 {
                    return Err(MatchError::TooEarly);
                }
                if self.draw_offer == Some(opponent) {
                    // Both want it: that is an agreement.
                    self.finish(GameResult::draw(Termination::Agreement));
                } else {
                    self.draw_offer = Some(me);
                }
                Ok(())
            }
            Action::AcceptDraw => {
                if self.draw_offer != Some(opponent) {
                    return Err(MatchError::NoOffer);
                }
                self.finish(GameResult::draw(Termination::Agreement));
                Ok(())
            }
            Action::DeclineDraw => {
                if self.draw_offer != Some(opponent) {
                    return Err(MatchError::NoOffer);
                }
                self.draw_offer = None;
                Ok(())
            }
            Action::ClaimAbandon => {
                if !self.claimable(me, now) {
                    return Err(MatchError::CannotClaim);
                }
                if self.history.len() < 2 {
                    // Nothing was played, so there is no win to give.
                    self.abort();
                } else {
                    self.finish(GameResult::win_for(me, Termination::Abandonment));
                }
                Ok(())
            }
        }
    }

    fn play(&mut self, me: Color, uci: &str, ply: usize, now: Instant) -> Result<(), MatchError> {
        if me != self.turn() {
            return Err(MatchError::NotYourTurn);
        }
        if ply != self.history.len() {
            return Err(MatchError::Stale {
                expected: self.history.len(),
            });
        }
        let position =
            Position::from_fen(&self.fen).map_err(|e| MatchError::Internal(e.to_string()))?;
        let outcome = position.play(uci).map_err(|e| match e {
            ChessError::IllegalMove {
                message,
                legal_moves,
                ..
            } => MatchError::Illegal {
                message,
                legal_moves,
            },
            other => MatchError::Internal(other.to_string()),
        })?;

        // The clock of the player who moved. `tick` has already made sure it had not run out.
        if let (Some(since), Some(tc)) = (self.running_since, self.time_control) {
            let left = self.remaining(me, now);
            debug_assert!(millis_between(since, now) <= self.clock_ms[index(me)]);
            self.clock_ms[index(me)] = left + tc.increment_ms;
        }

        // How long the mover thought: from the moment the move was theirs to make. Measured by the server, so it cannot be
        // claimed by the client. After a restart the turn starts again at the restart, so that one move reads short.
        let mut played = ply_of(&outcome);
        played.think_ms =
            Some(millis_between(self.turn_started, now).min(u64::from(u32::MAX)) as u32);
        self.history.push(played);
        self.fen = outcome.after.fen();
        self.draw_offer = None;
        self.turn_started = now;

        if let Some(result) = outcome.after.result() {
            self.finish(result);
        } else if self.history.len() >= 2 && self.time_control.is_some() {
            self.running_since = Some(now);
        } else {
            self.running_since = None;
        }
        Ok(())
    }

    /// May `claimer` take the win now?
    fn claimable(&self, claimer: Color, now: Instant) -> bool {
        self.status == MatchStatus::InProgress
            && self.gone_since[index(claimer.opposite())]
                .is_some_and(|gone| now >= gone + self.timing.grace)
    }

    // ---------------------------------------------------------------- time

    /// Applies whatever the clock says is due at `now`: a flag falling, a first move that never came, an invitation
    /// nobody took up. Called before everything else, so a late move is judged against a clock that already ran out.
    pub fn tick(&mut self, now: Instant) {
        match self.status {
            MatchStatus::Waiting => {
                if now >= self.created_at + self.timing.waiting {
                    self.abort();
                }
            }
            MatchStatus::InProgress => {
                if let Some(since) = self.running_since {
                    let loser = self.turn();
                    let left = Duration::from_millis(self.clock_ms[index(loser)]);
                    if now >= since + left {
                        self.flag(loser);
                    }
                } else if self.history.len() < 2
                    && now >= self.turn_started + self.timing.first_move
                {
                    self.abort();
                }
            }
            MatchStatus::Finished | MatchStatus::Aborted => {}
        }
    }

    /// `loser`'s clock ran out. The opponent wins, unless they could not have mated whatever happened.
    fn flag(&mut self, loser: Color) {
        self.clock_ms[index(loser)] = 0;
        let winner = loser.opposite();
        let can_win = Position::from_fen(&self.fen)
            .and_then(|p| p.has_mating_material(winner))
            // If the position cannot be read, the flag stands: a clock that ran out is a loss.
            .unwrap_or(true);
        let result = if can_win {
            GameResult::win_for(winner, Termination::Timeout)
        } else {
            GameResult::draw(Termination::Timeout)
        };
        self.finish(result);
    }

    /// The next moment something happens by itself, or `None` if nothing will.
    pub fn next_deadline(&self, now: Instant) -> Option<Instant> {
        let mut soonest: Option<Instant> = None;
        let mut consider = |at: Instant| soonest = Some(soonest.map_or(at, |s| s.min(at)));
        match self.status {
            MatchStatus::Waiting => consider(self.created_at + self.timing.waiting),
            MatchStatus::InProgress => {
                if let Some(since) = self.running_since {
                    consider(since + Duration::from_millis(self.clock_ms[index(self.turn())]));
                } else if self.history.len() < 2 {
                    consider(self.turn_started + self.timing.first_move);
                }
                for gone in self.gone_since.iter().flatten() {
                    let claimable_at = *gone + self.timing.grace;
                    if claimable_at > now {
                        consider(claimable_at);
                    }
                }
            }
            MatchStatus::Finished | MatchStatus::Aborted => {}
        }
        soonest
    }

    pub fn snapshot(&self, now: Instant) -> MatchSnapshot {
        MatchSnapshot {
            id: self.id.clone(),
            time_control: self.time_control,
            status: self.status,
            white: self.seats[0].clone(),
            black: self.seats[1].clone(),
            start_fen: self.start_fen.clone(),
            fen: self.fen.clone(),
            history: self.history.clone(),
            result: self.result,
            clock_ms: [
                self.remaining(Color::White, now),
                self.remaining(Color::Black, now),
            ],
            running: self.running_since.map(|_| self.turn()),
            taken_at: now,
            draw_offer: self.draw_offer,
            connected: [self.connections[0] > 0, self.connections[1] > 0],
            can_claim: [
                self.claimable(Color::White, now),
                self.claimable(Color::Black, now),
            ],
            abandon_grace_seconds: self.timing.grace.as_secs(),
        }
    }
}

// ---------------------------------------------------------------------- saving and restoring

fn status_name(status: MatchStatus) -> &'static str {
    match status {
        MatchStatus::Waiting => "WAITING",
        MatchStatus::InProgress => "IN_PROGRESS",
        MatchStatus::Finished => "FINISHED",
        MatchStatus::Aborted => "ABORTED",
    }
}

fn parse_status(text: &str) -> Result<MatchStatus, StoreError> {
    match text {
        "WAITING" => Ok(MatchStatus::Waiting),
        "IN_PROGRESS" => Ok(MatchStatus::InProgress),
        "FINISHED" => Ok(MatchStatus::Finished),
        "ABORTED" => Ok(MatchStatus::Aborted),
        other => Err(StoreError::Corrupt(format!(
            "'{other}' is not a match status"
        ))),
    }
}

fn seat_rec(seat: &Option<Seat>) -> Option<SeatRec> {
    seat.as_ref().map(|s| SeatRec {
        subject: s.subject.clone(),
        name: s.name.clone(),
    })
}

fn seat_of(rec: &Option<SeatRec>) -> Option<Seat> {
    rec.as_ref().map(|s| Seat {
        subject: s.subject.clone(),
        name: s.name.clone(),
    })
}

impl MatchState {
    /// What changes in a match that is worth writing down. Connections and clocks counting down are not: the clocks are
    /// worked out from the moves and from who is on move.
    fn fingerprint(&self) -> (MatchStatus, usize, Option<Color>, bool, bool) {
        (
            self.status,
            self.history.len(),
            self.draw_offer,
            self.seats[0].is_some(),
            self.seats[1].is_some(),
        )
    }

    /// The match as stored. `seq` rises with every write, so a write that arrives late can be told from a current one.
    pub fn record(
        &mut self,
        instance: &str,
        seq: u64,
        now: Instant,
        wall: NaiveDateTime,
    ) -> MatchRecord {
        if self.is_over() && self.finished_wall.is_none() {
            self.finished_wall = Some(wall);
        }
        MatchRecord {
            id: self.id.clone(),
            instance: instance.to_string(),
            status: status_name(self.status).to_string(),
            initial_ms: self.time_control.map(|t| t.initial_ms),
            increment_ms: self.time_control.map(|t| t.increment_ms),
            white: seat_rec(&self.seats[0]),
            black: seat_rec(&self.seats[1]),
            start_fen: self.start_fen.clone(),
            moves: convert::moves_rec(&self.history),
            result: self.result.map(convert::result_rec),
            white_ms: self.remaining(Color::White, now),
            black_ms: self.remaining(Color::Black, now),
            running: self
                .running_since
                .map(|_| color_name(self.turn()).to_string()),
            draw_offer: self.draw_offer.map(|c| color_name(c).to_string()),
            seq,
            created_at: self.created_wall,
            updated_at: wall,
            finished_at: self.finished_wall,
        }
    }

    /// Rebuilds a match after a restart. Time the server was down is not charged to anybody: a clock that was running
    /// starts again from what it showed, and an invitation keeps the age it had. Nobody is connected yet, so each player
    /// counts as gone from this moment, and the usual grace period applies before the other can claim a win.
    pub fn restore(
        record: &MatchRecord,
        timing: Timing,
        now: Instant,
        wall: NaiveDateTime,
    ) -> Result<MatchState, StoreError> {
        let status = parse_status(&record.status)?;
        let (history, end) = convert::replay(&record.start_fen, &record.moves)?;
        let time_control = match (record.initial_ms, record.increment_ms) {
            (Some(initial_ms), Some(increment_ms)) => Some(TimeControl {
                initial_ms,
                increment_ms,
            }),
            _ => None,
        };
        let seats = [seat_of(&record.white), seat_of(&record.black)];
        let age = Duration::from_secs((wall - record.created_at).num_seconds().max(0) as u64);
        let playing = status == MatchStatus::InProgress;
        Ok(MatchState {
            id: record.id.clone(),
            time_control,
            timing,
            status,
            fen: end.fen(),
            start_fen: record.start_fen.clone(),
            history: history.clone(),
            result: record
                .result
                .as_ref()
                .map(convert::parse_result)
                .transpose()?,
            clock_ms: [record.white_ms, record.black_ms],
            running_since: (playing && time_control.is_some() && history.len() >= 2).then_some(now),
            turn_started: now,
            created_at: now.checked_sub(age).unwrap_or(now),
            draw_offer: record.draw_offer.as_deref().map(parse_color).transpose()?,
            connections: [0, 0],
            gone_since: [
                (playing && seats[0].is_some()).then_some(now),
                (playing && seats[1].is_some()).then_some(now),
            ],
            seats,
            created_wall: record.created_at,
            finished_wall: record.finished_at,
        })
    }
}

// ---------------------------------------------------------------------- the actor

type Reply = oneshot::Sender<Result<(), MatchError>>;

enum Command {
    Join {
        who: Principal,
        reply: Reply,
    },
    Attach {
        subject: String,
        reply: Reply,
    },
    Detach {
        subject: String,
    },
    Act {
        subject: String,
        action: Action,
        reply: Reply,
    },
}

/// A way to reach one match. Cheap to copy.
#[derive(Clone)]
pub struct MatchHandle {
    commands: mpsc::UnboundedSender<Command>,
    state: watch::Receiver<Arc<MatchSnapshot>>,
}

impl MatchHandle {
    /// The match as it is now. Never waits.
    pub fn snapshot(&self) -> Arc<MatchSnapshot> {
        self.state.borrow().clone()
    }

    /// A feed of the match: it changes every time the match does.
    pub fn watch(&self) -> watch::Receiver<Arc<MatchSnapshot>> {
        self.state.clone()
    }

    pub async fn join(&self, who: Principal) -> Result<(), MatchError> {
        self.ask(|reply| Command::Join { who, reply }).await
    }

    pub async fn act(&self, subject: &str, action: Action) -> Result<(), MatchError> {
        self.ask(|reply| Command::Act {
            subject: subject.to_string(),
            action,
            reply,
        })
        .await
    }

    /// Registers a live connection for this person. Dropping the guard registers its end.
    pub async fn attach(&self, subject: &str) -> Result<Attached, MatchError> {
        self.ask(|reply| Command::Attach {
            subject: subject.to_string(),
            reply,
        })
        .await?;
        Ok(Attached {
            handle: self.clone(),
            subject: subject.to_string(),
        })
    }

    async fn ask(&self, command: impl FnOnce(Reply) -> Command) -> Result<(), MatchError> {
        let (reply, answer) = oneshot::channel();
        self.commands
            .send(command(reply))
            .map_err(|_| MatchError::Internal("the match is no longer running".into()))?;
        answer
            .await
            .map_err(|_| MatchError::Internal("the match is no longer running".into()))?
    }
}

/// Proof that a person has a live connection to a match. When it is dropped, however the connection ended, the match is
/// told, so "gone" never depends on a handler remembering to say so.
pub struct Attached {
    handle: MatchHandle,
    subject: String,
}

impl Drop for Attached {
    fn drop(&mut self) {
        let _ = self.handle.commands.send(Command::Detach {
            subject: std::mem::take(&mut self.subject),
        });
    }
}

/// How a match hands its record to the writer.
#[derive(Clone)]
struct Persist {
    instance: String,
    tx: mpsc::UnboundedSender<WriterMsg>,
}

enum WriterMsg {
    Save(Box<MatchRecord>),
    /// Answered once everything sent before it has been written (or tried).
    Flush(oneshot::Sender<()>),
    /// A timer: try the writes that failed again.
    Retry,
}

/// Writes every record the matches hand over, in the background, so a move never waits for the database. Writes for the
/// same match are merged (only the newest is needed). One that fails is kept and tried again every few seconds.
async fn writer(
    store: Arc<dyn Store>,
    status: Arc<StoreStatus>,
    mut inbox: mpsc::UnboundedReceiver<WriterMsg>,
) {
    const RETRY_AFTER: Duration = Duration::from_secs(2);
    let mut pending: HashMap<String, MatchRecord> = HashMap::new();
    loop {
        let first = if pending.is_empty() {
            inbox.recv().await
        } else {
            tokio::time::timeout(RETRY_AFTER, inbox.recv())
                .await
                .unwrap_or(Some(WriterMsg::Retry))
        };
        let Some(first) = first else { break };
        let mut flushes = Vec::new();
        let mut absorb = |message: WriterMsg| match message {
            WriterMsg::Save(record) => {
                let newer = pending
                    .get(&record.id)
                    .is_none_or(|old| old.seq < record.seq);
                if newer {
                    pending.insert(record.id.clone(), *record);
                }
            }
            WriterMsg::Flush(done) => flushes.push(done),
            WriterMsg::Retry => {}
        };
        absorb(first);
        while let Ok(more) = inbox.try_recv() {
            absorb(more);
        }
        let mut failed = HashMap::new();
        for (id, record) in pending.drain() {
            match store.save_match(&record).await {
                Ok(()) => status.ok(),
                Err(e) => {
                    tracing::error!("Could not save match {id}: {e}. Trying again shortly.");
                    status.failed(e.to_string());
                    failed.insert(id, record);
                }
            }
        }
        pending = failed;
        for done in flushes {
            let _ = done.send(());
        }
    }
}

fn start(state: MatchState, persist: Persist, seq: u64) -> MatchHandle {
    let (commands, inbox) = mpsc::unbounded_channel();
    let (publish, watching) = watch::channel(Arc::new(state.snapshot(Instant::now())));
    tokio::spawn(run(state, inbox, publish, persist, seq));
    MatchHandle {
        commands,
        state: watching,
    }
}

fn save(persist: &Persist, state: &mut MatchState, seq: &mut u64, now: Instant) {
    *seq += 1;
    let record = state.record(&persist.instance, *seq, now, chrono::Utc::now().naive_utc());
    let _ = persist.tx.send(WriterMsg::Save(Box::new(record)));
}

async fn run(
    mut state: MatchState,
    mut inbox: mpsc::UnboundedReceiver<Command>,
    publish: watch::Sender<Arc<MatchSnapshot>>,
    persist: Persist,
    mut seq: u64,
) {
    loop {
        let now = Instant::now();
        let wake = state.next_deadline(now);
        let timer = async {
            match wake {
                Some(at) => tokio::time::sleep_until(at).await,
                None => std::future::pending().await,
            }
        };
        let before = state.fingerprint();
        tokio::select! {
            command = inbox.recv() => {
                let Some(command) = command else { break };
                let now = Instant::now();
                // Publish the new state before answering, so whoever asked can read the result of what they did.
                let answer = match command {
                    Command::Join { who, reply } => Some((reply, state.join(&who, now))),
                    Command::Attach { subject, reply } => Some((reply, state.attach(&subject, now))),
                    Command::Detach { subject } => {
                        state.detach(&subject, now);
                        None
                    }
                    Command::Act { subject, action, reply } => {
                        Some((reply, state.apply(&subject, action, now)))
                    }
                };
                if state.fingerprint() != before {
                    save(&persist, &mut state, &mut seq, now);
                }
                publish.send_replace(Arc::new(state.snapshot(now)));
                if let Some((reply, outcome)) = answer {
                    let _ = reply.send(outcome);
                }
            }
            () = timer => {
                let now = Instant::now();
                state.tick(now);
                if state.fingerprint() != before {
                    save(&persist, &mut state, &mut seq, now);
                }
                publish.send_replace(Arc::new(state.snapshot(now)));
            }
        }
    }
}

// ---------------------------------------------------------------------- where matches live

/// The matches this server instance is running, and the way to find the ones it is not.
///
/// A live match is run by exactly one instance: its clock is a task in that process. Every change is written to the
/// database (in the background), so after a restart the instance rebuilds its live matches from there. A match that has
/// ended can be read by any instance. A live match that belongs to another instance is not run here: with several
/// instances, send every request about a match to the instance that owns it (see "Scaling" in the README).
pub struct MatchRegistry {
    matches: RwLock<HashMap<String, MatchHandle>>,
    timing: Timing,
    store: Arc<dyn Store>,
    status: Arc<StoreStatus>,
    persist: Persist,
    writer_inbox: std::sync::Mutex<Option<mpsc::UnboundedReceiver<WriterMsg>>>,
}

impl MatchRegistry {
    pub fn new(
        config: &MatchConfig,
        store: Arc<dyn Store>,
        status: Arc<StoreStatus>,
        instance: String,
    ) -> MatchRegistry {
        let (tx, rx) = mpsc::unbounded_channel();
        MatchRegistry {
            matches: RwLock::new(HashMap::new()),
            timing: Timing::from(config),
            store,
            status,
            persist: Persist { instance, tx },
            writer_inbox: std::sync::Mutex::new(Some(rx)),
        }
    }

    /// A registry over the in-memory stand-in, for tests.
    #[cfg(any(test, feature = "test-doubles"))]
    pub fn volatile(config: &MatchConfig) -> MatchRegistry {
        MatchRegistry::new(
            config,
            Arc::new(MemoryStore::new()),
            Arc::new(StoreStatus::new("MEMORY")),
            "main".into(),
        )
    }

    /// Starts the background writer the first time it is needed (it needs a running Tokio runtime).
    fn ensure_writer(&self) {
        if let Some(inbox) = self.writer_inbox.lock().expect("writer lock").take() {
            tokio::spawn(writer(self.store.clone(), self.status.clone(), inbox));
        }
    }

    /// Starts a match's task and remembers it. If one is already running under that id, that one is returned.
    ///
    /// A new match is handed to the writer here, before its task exists, so by the time the caller has a handle the first
    /// record is already queued and a flush cannot miss it.
    fn adopt(&self, mut state: MatchState, mut seq: u64, save_first: bool) -> MatchHandle {
        self.ensure_writer();
        let id = state.id.clone();
        let mut matches = self.matches.write().expect("matches lock");
        if let Some(existing) = matches.get(&id) {
            return existing.clone();
        }
        if save_first {
            save(&self.persist, &mut state, &mut seq, Instant::now());
        }
        let handle = start(state, self.persist.clone(), seq);
        matches.insert(id, handle.clone());
        handle
    }

    /// Makes a match with the creator seated. `color` is the side they take; `None` means "pick for me".
    pub fn create(
        &self,
        creator: &Principal,
        color: Option<Color>,
        time_control: Option<TimeControl>,
    ) -> MatchHandle {
        // The id starts with this instance's name, so a load balancer can send every request about the match to the one
        // instance that runs it. The rest is random and cannot be guessed.
        let id = format!("{}-{}", self.persist.instance, Uuid::new_v4().simple());
        let color = color.unwrap_or_else(|| {
            // Any bit of a random id is a fair coin.
            if Uuid::new_v4().as_bytes()[0] & 1 == 0 {
                Color::White
            } else {
                Color::Black
            }
        });
        let state = MatchState::new(
            id,
            creator,
            color,
            time_control,
            self.timing,
            Instant::now(),
        );
        self.adopt(state, 0, true)
    }

    /// The match, from memory or else from the database. `None` if there is no such match, or if it is a live one that
    /// another instance runs.
    pub async fn find(&self, id: &str) -> Result<Option<MatchHandle>, StoreError> {
        if let Some(handle) = self.matches.read().expect("matches lock").get(id).cloned() {
            return Ok(Some(handle));
        }
        let record = match self.store.load_match(id).await {
            Ok(r) => {
                self.status.ok();
                r
            }
            Err(e) => {
                self.status.failed(e.to_string());
                return Err(e);
            }
        };
        let Some(record) = record else {
            return Ok(None);
        };
        let live = matches!(record.status.as_str(), "WAITING" | "IN_PROGRESS");
        if logbook::branch!(
            "matches.live_but_run_by_another_instance",
            live && record.instance != self.persist.instance,
            id = id,
            owner = record.instance.as_str()
        ) {
            tracing::warn!(
                "A request for match {id} reached instance '{}', but the match is run by instance '{}'. \
                 The load balancer should route matches by the start of their id.",
                self.persist.instance,
                record.instance
            );
            return Ok(None);
        }
        let state = MatchState::restore(
            &record,
            self.timing,
            Instant::now(),
            chrono::Utc::now().naive_utc(),
        )?;
        Ok(Some(self.adopt(state, record.seq, false)))
    }

    /// Rebuilds this instance's live matches from the database. Call once at start-up. Returns how many came back.
    pub async fn recover(&self) -> Result<usize, StoreError> {
        let records = self.store.live_matches(&self.persist.instance).await?;
        let mut restored = 0;
        for record in records {
            match MatchState::restore(
                &record,
                self.timing,
                Instant::now(),
                chrono::Utc::now().naive_utc(),
            ) {
                Ok(state) => {
                    self.adopt(state, record.seq, false);
                    restored += 1;
                }
                Err(e) => tracing::error!(
                    "Match {} could not be restored and is skipped: {e}",
                    record.id
                ),
            }
        }
        Ok(restored)
    }

    /// Forgets matches that ended more than `ended_for` ago. They stay in the database and are read back if asked for.
    pub fn sweep(&self, ended_for: Duration) -> usize {
        let now = Instant::now();
        let mut matches = self.matches.write().expect("matches lock");
        let before = matches.len();
        matches.retain(|_, h| {
            let s = h.snapshot();
            !(s.is_over() && s.age(now) > ended_for)
        });
        before - matches.len()
    }

    /// How many matches are held in memory.
    pub fn held(&self) -> usize {
        self.matches.read().expect("matches lock").len()
    }

    /// Waits until everything handed to the writer so far has been written. Call before the server exits.
    pub async fn flush(&self) {
        let (done, wait) = oneshot::channel();
        if self.persist.tx.send(WriterMsg::Flush(done)).is_ok() {
            let _ = tokio::time::timeout(Duration::from_secs(10), wait).await;
        }
    }
}

// ---------------------------------------------------------------------- tests

#[cfg(test)]
mod tests {
    use super::*;

    fn person(name: &str) -> Principal {
        Principal {
            subject: name.into(),
            name: Some(name.into()),
        }
    }

    fn timing() -> Timing {
        Timing {
            first_move: Duration::from_secs(60),
            waiting: Duration::from_secs(1800),
            grace: Duration::from_secs(60),
        }
    }

    fn secs(n: u64) -> Duration {
        Duration::from_secs(n)
    }

    fn mv(uci: &str, ply: usize) -> Action {
        Action::Move {
            uci: uci.into(),
            ply,
        }
    }

    /// Alice (White) and Bob (Black), 5 minutes + 2 seconds, both seated.
    fn started(t0: Instant) -> MatchState {
        let mut m = MatchState::new(
            "m".into(),
            &person("alice"),
            Color::White,
            Some(TimeControl {
                initial_ms: 300_000,
                increment_ms: 2_000,
            }),
            timing(),
            t0,
        );
        m.join(&person("bob"), t0).unwrap();
        m
    }

    fn unlimited(t0: Instant) -> MatchState {
        let mut m = MatchState::new(
            "m".into(),
            &person("alice"),
            Color::White,
            None,
            timing(),
            t0,
        );
        m.join(&person("bob"), t0).unwrap();
        m
    }

    /// Plays the moves in order, alternating alice and bob, all at time `at`.
    fn play_all(m: &mut MatchState, moves: &[&str], at: Instant) {
        for (i, uci) in moves.iter().enumerate() {
            let who = if i % 2 == 0 { "alice" } else { "bob" };
            m.apply(who, mv(uci, i), at).unwrap();
        }
    }

    #[test]
    fn each_move_remembers_how_long_the_mover_thought() {
        let t0 = Instant::now();
        let mut m = unlimited(t0);
        m.apply("alice", mv("e2e4", 0), t0 + secs(7)).unwrap();
        m.apply("bob", mv("e7e5", 1), t0 + secs(9)).unwrap();
        let thought: Vec<_> = m
            .snapshot(t0 + secs(9))
            .history
            .iter()
            .map(|p| p.think_ms)
            .collect();
        assert_eq!(thought, vec![Some(7_000), Some(2_000)]);
    }

    // ------------------------------------------------------------ joining

    #[test]
    fn the_second_person_takes_the_open_seat_and_the_match_starts() {
        let t0 = Instant::now();
        let mut m = MatchState::new(
            "m".into(),
            &person("alice"),
            Color::Black,
            None,
            timing(),
            t0,
        );
        assert_eq!(m.status(), MatchStatus::Waiting);
        m.join(&person("bob"), t0).unwrap();
        let s = m.snapshot(t0);
        assert_eq!(s.status, MatchStatus::InProgress);
        assert_eq!(s.black.as_ref().unwrap().subject, "alice");
        assert_eq!(s.white.as_ref().unwrap().subject, "bob");
    }

    #[test]
    fn joining_again_changes_nothing_and_a_third_person_is_refused() {
        let t0 = Instant::now();
        let mut m = started(t0);
        m.join(&person("alice"), t0).unwrap();
        m.join(&person("bob"), t0).unwrap();
        assert_eq!(m.join(&person("carol"), t0), Err(MatchError::Full));
    }

    #[test]
    fn nobody_can_join_a_match_that_has_ended() {
        let t0 = Instant::now();
        let mut m = started(t0);
        m.apply("alice", Action::Resign, t0).unwrap();
        assert_eq!(m.join(&person("carol"), t0), Err(MatchError::Over));
    }

    #[test]
    fn an_invitation_nobody_takes_up_runs_out() {
        let t0 = Instant::now();
        let mut m = MatchState::new(
            "m".into(),
            &person("alice"),
            Color::White,
            None,
            timing(),
            t0,
        );
        assert_eq!(m.next_deadline(t0), Some(t0 + secs(1800)));
        m.tick(t0 + secs(1799));
        assert_eq!(m.status(), MatchStatus::Waiting);
        m.tick(t0 + secs(1800));
        assert_eq!(m.status(), MatchStatus::Aborted);
        assert_eq!(
            m.join(&person("bob"), t0 + secs(1801)),
            Err(MatchError::Over)
        );
    }

    #[test]
    fn the_creator_can_withdraw_a_waiting_match_and_nothing_else() {
        let t0 = Instant::now();
        let mut m = MatchState::new(
            "m".into(),
            &person("alice"),
            Color::White,
            None,
            timing(),
            t0,
        );
        assert_eq!(
            m.apply("alice", mv("e2e4", 0), t0),
            Err(MatchError::NotStarted)
        );
        assert_eq!(
            m.apply("alice", Action::Resign, t0),
            Err(MatchError::NotStarted)
        );
        m.apply("alice", Action::Abort, t0).unwrap();
        assert_eq!(m.status(), MatchStatus::Aborted);
    }

    // ------------------------------------------------------------ moves

    #[test]
    fn a_stranger_cannot_do_anything() {
        let t0 = Instant::now();
        let mut m = started(t0);
        assert_eq!(
            m.apply("carol", mv("e2e4", 0), t0),
            Err(MatchError::NotAPlayer)
        );
        assert_eq!(m.attach("carol", t0), Err(MatchError::NotAPlayer));
    }

    #[test]
    fn moves_must_be_in_turn_legal_and_aimed_at_the_current_position() {
        let t0 = Instant::now();
        let mut m = started(t0);
        assert_eq!(
            m.apply("bob", mv("e7e5", 0), t0),
            Err(MatchError::NotYourTurn)
        );
        assert_eq!(
            m.apply("alice", mv("e2e4", 3), t0),
            Err(MatchError::Stale { expected: 0 })
        );
        let Err(MatchError::Illegal { legal_moves, .. }) = m.apply("alice", mv("e2e5", 0), t0)
        else {
            panic!("an illegal move is refused with the legal ones");
        };
        assert_eq!(legal_moves.len(), 20);
        m.apply("alice", mv("e2e4", 0), t0).unwrap();
        // The same move again, as a double click or a retry would send it.
        assert_eq!(
            m.apply("alice", mv("e2e4", 0), t0),
            Err(MatchError::NotYourTurn)
        );
        assert_eq!(
            m.apply("bob", mv("e7e5", 0), t0),
            Err(MatchError::Stale { expected: 1 })
        );
    }

    #[test]
    fn scholars_mate_ends_the_match_with_a_checkmate() {
        let t0 = Instant::now();
        let mut m = started(t0);
        play_all(
            &mut m,
            &["e2e4", "e7e5", "d1h5", "b8c6", "f1c4", "g8f6", "h5f7"],
            t0,
        );
        let s = m.snapshot(t0);
        assert_eq!(s.status, MatchStatus::Finished);
        let result = s.result.unwrap();
        assert_eq!(result.reason, Termination::Checkmate);
        assert_eq!(result.outcome, chess_core::Outcome::WhiteWin);
        assert_eq!(s.running, None, "no clock runs after the game");
        assert_eq!(m.apply("bob", Action::Resign, t0), Err(MatchError::Over));
        assert_eq!(m.next_deadline(t0), None);
    }

    // ------------------------------------------------------------ clocks

    #[test]
    fn no_clock_runs_until_both_players_have_moved() {
        let t0 = Instant::now();
        let mut m = started(t0);
        m.apply("alice", mv("e2e4", 0), t0 + secs(50)).unwrap();
        let s = m.snapshot(t0 + secs(50));
        assert_eq!(s.running, None);
        m.apply("bob", mv("e7e5", 1), t0 + secs(55)).unwrap();
        // 55 seconds went by, and none of it was charged. No increment either: the clocks were not running.
        let s = m.snapshot(t0 + secs(55));
        assert_eq!(s.clock_at(Color::White, t0 + secs(55)), Some(300_000));
        assert_eq!(s.clock_at(Color::Black, t0 + secs(55)), Some(300_000));
        assert_eq!(s.running, Some(Color::White), "White's clock starts now");
    }

    #[test]
    fn a_move_costs_the_time_it_took_and_earns_the_increment() {
        let t0 = Instant::now();
        let mut m = started(t0);
        play_all(&mut m, &["e2e4", "e7e5"], t0);
        // White thinks for 10 seconds.
        m.apply("alice", mv("g1f3", 2), t0 + secs(10)).unwrap();
        let s = m.snapshot(t0 + secs(10));
        assert_eq!(
            s.clock_at(Color::White, t0 + secs(10)),
            Some(300_000 - 10_000 + 2_000)
        );
        assert_eq!(s.running, Some(Color::Black));
        // Black's clock is running and shows it.
        assert_eq!(
            s.clock_at(Color::Black, t0 + secs(14)),
            Some(300_000 - 4_000)
        );
        // The side not on move keeps what it has.
        assert_eq!(
            s.clock_at(Color::White, t0 + secs(14)),
            Some(300_000 - 10_000 + 2_000)
        );
    }

    #[test]
    fn a_clock_that_runs_out_loses_the_game() {
        let t0 = Instant::now();
        let mut m = started(t0);
        play_all(&mut m, &["e2e4", "e7e5"], t0);
        assert_eq!(m.next_deadline(t0), Some(t0 + secs(300)));
        m.tick(t0 + Duration::from_millis(299_999));
        assert_eq!(m.status(), MatchStatus::InProgress);
        m.tick(t0 + secs(300));
        let s = m.snapshot(t0 + secs(300));
        assert_eq!(s.status, MatchStatus::Finished);
        let result = s.result.unwrap();
        assert_eq!(result.reason, Termination::Timeout);
        assert_eq!(result.outcome, chess_core::Outcome::BlackWin);
        assert_eq!(s.clock_at(Color::White, t0 + secs(400)), Some(0));
    }

    #[test]
    fn a_move_that_arrives_after_the_flag_fell_is_too_late() {
        let t0 = Instant::now();
        let mut m = started(t0);
        play_all(&mut m, &["e2e4", "e7e5"], t0);
        // The server was not told anything between, and the clock ran out in the meantime.
        assert_eq!(
            m.apply("alice", mv("g1f3", 2), t0 + secs(301)),
            Err(MatchError::Over)
        );
        assert_eq!(m.snapshot(t0 + secs(301)).history.len(), 2);
        assert_eq!(
            m.snapshot(t0 + secs(301)).result.unwrap().outcome,
            chess_core::Outcome::BlackWin
        );
    }

    #[test]
    fn running_out_of_time_against_a_side_that_cannot_mate_is_a_draw() {
        let t0 = Instant::now();
        let mut m = started(t0);
        play_all(&mut m, &["e2e4", "e7e5", "g1f3", "b8c6"], t0);
        // White to move, and Black has only a king left: Black could never mate, however White's clock ends.
        m.fen = "k7/8/8/8/8/8/8/K6N w - - 0 1".into();
        m.tick(t0 + secs(400));
        let result = m.snapshot(t0 + secs(400)).result.unwrap();
        assert_eq!(result.outcome, chess_core::Outcome::Draw);
        assert_eq!(result.reason, Termination::Timeout);
    }

    #[test]
    fn running_out_of_time_against_a_side_with_mating_material_is_a_loss() {
        let t0 = Instant::now();
        let mut m = started(t0);
        play_all(&mut m, &["e2e4", "e7e5", "g1f3", "b8c6"], t0);
        m.fen = "k7/8/8/8/8/8/p7/K6N w - - 0 1".into();
        m.tick(t0 + secs(400));
        assert_eq!(
            m.snapshot(t0 + secs(400)).result.unwrap().outcome,
            chess_core::Outcome::BlackWin
        );
    }

    #[test]
    fn a_first_move_that_never_comes_ends_the_match_unplayed() {
        let t0 = Instant::now();
        let mut m = started(t0);
        assert_eq!(m.next_deadline(t0), Some(t0 + secs(60)));
        m.apply("alice", mv("e2e4", 0), t0 + secs(30)).unwrap();
        // Black has 60 seconds from when the move was handed over, not from the start.
        assert_eq!(m.next_deadline(t0 + secs(30)), Some(t0 + secs(90)));
        m.tick(t0 + secs(89));
        assert_eq!(m.status(), MatchStatus::InProgress);
        m.tick(t0 + secs(90));
        assert_eq!(m.status(), MatchStatus::Aborted);
        assert!(m.snapshot(t0 + secs(90)).result.is_none());
    }

    #[test]
    fn a_match_without_clocks_never_times_out() {
        let t0 = Instant::now();
        let mut m = unlimited(t0);
        play_all(&mut m, &["e2e4", "e7e5"], t0);
        assert_eq!(m.next_deadline(t0), None);
        m.tick(t0 + secs(86_400 * 30));
        assert_eq!(m.status(), MatchStatus::InProgress);
        let s = m.snapshot(t0);
        assert_eq!(s.clock_at(Color::White, t0), None);
        assert_eq!(s.running, None);
    }

    // ------------------------------------------------------------ ending it other ways

    #[test]
    fn resigning_gives_the_win_to_the_other_player() {
        let t0 = Instant::now();
        let mut m = started(t0);
        play_all(&mut m, &["e2e4", "e7e5"], t0);
        m.apply("bob", Action::Resign, t0).unwrap();
        let result = m.snapshot(t0).result.unwrap();
        assert_eq!(result.outcome, chess_core::Outcome::WhiteWin);
        assert_eq!(result.reason, Termination::Resignation);
    }

    #[test]
    fn a_match_can_be_aborted_until_both_players_have_moved() {
        let t0 = Instant::now();
        let mut m = started(t0);
        m.apply("alice", mv("e2e4", 0), t0).unwrap();
        m.apply("bob", Action::Abort, t0).unwrap();
        assert_eq!(m.status(), MatchStatus::Aborted);

        let mut m = started(t0);
        play_all(&mut m, &["e2e4", "e7e5"], t0);
        assert_eq!(
            m.apply("alice", Action::Abort, t0),
            Err(MatchError::CannotAbort)
        );
        assert_eq!(m.status(), MatchStatus::InProgress);
    }

    #[test]
    fn a_draw_needs_both_players_to_want_it() {
        let t0 = Instant::now();
        let mut m = started(t0);
        assert_eq!(
            m.apply("alice", Action::OfferDraw, t0),
            Err(MatchError::TooEarly)
        );
        play_all(&mut m, &["e2e4", "e7e5"], t0);
        assert_eq!(
            m.apply("bob", Action::AcceptDraw, t0),
            Err(MatchError::NoOffer)
        );

        m.apply("alice", Action::OfferDraw, t0).unwrap();
        assert_eq!(m.snapshot(t0).draw_offer, Some(Color::White));
        // Offering the same draw twice is harmless.
        m.apply("alice", Action::OfferDraw, t0).unwrap();
        // The person who offered cannot accept their own offer.
        assert_eq!(
            m.apply("alice", Action::AcceptDraw, t0),
            Err(MatchError::NoOffer)
        );
        m.apply("bob", Action::AcceptDraw, t0).unwrap();
        let result = m.snapshot(t0).result.unwrap();
        assert_eq!(result.outcome, chess_core::Outcome::Draw);
        assert_eq!(result.reason, Termination::Agreement);
    }

    #[test]
    fn offering_a_draw_to_someone_who_offered_one_is_an_agreement() {
        let t0 = Instant::now();
        let mut m = started(t0);
        play_all(&mut m, &["e2e4", "e7e5"], t0);
        m.apply("alice", Action::OfferDraw, t0).unwrap();
        m.apply("bob", Action::OfferDraw, t0).unwrap();
        assert_eq!(m.status(), MatchStatus::Finished);
        assert_eq!(
            m.snapshot(t0).result.unwrap().reason,
            Termination::Agreement
        );
    }

    #[test]
    fn declining_or_simply_moving_withdraws_an_offer() {
        let t0 = Instant::now();
        let mut m = started(t0);
        play_all(&mut m, &["e2e4", "e7e5"], t0);
        m.apply("alice", Action::OfferDraw, t0).unwrap();
        m.apply("bob", Action::DeclineDraw, t0).unwrap();
        assert_eq!(m.snapshot(t0).draw_offer, None);
        m.apply("bob", Action::AcceptDraw, t0).unwrap_err();

        m.apply("alice", Action::OfferDraw, t0).unwrap();
        m.apply("alice", mv("g1f3", 2), t0).unwrap();
        assert_eq!(m.snapshot(t0).draw_offer, None, "a move cancels the offer");
    }

    // ------------------------------------------------------------ leaving

    #[test]
    fn a_player_who_stays_gone_can_be_beaten_after_the_grace_period() {
        let t0 = Instant::now();
        let mut m = started(t0);
        m.attach("alice", t0).unwrap();
        m.attach("bob", t0).unwrap();
        play_all(&mut m, &["e2e4", "e7e5"], t0);
        assert!(m.snapshot(t0).is_connected(Color::Black));

        m.detach("bob", t0 + secs(10));
        let s = m.snapshot(t0 + secs(10));
        assert!(!s.is_connected(Color::Black));
        assert!(!s.can_claim(Color::White));
        assert_eq!(
            m.apply("alice", Action::ClaimAbandon, t0 + secs(69)),
            Err(MatchError::CannotClaim)
        );
        assert!(m.snapshot(t0 + secs(70)).can_claim(Color::White));
        assert!(!m.snapshot(t0 + secs(70)).can_claim(Color::Black));
        m.apply("alice", Action::ClaimAbandon, t0 + secs(70))
            .unwrap();
        let result = m.snapshot(t0 + secs(70)).result.unwrap();
        assert_eq!(result.outcome, chess_core::Outcome::WhiteWin);
        assert_eq!(result.reason, Termination::Abandonment);
    }

    #[test]
    fn coming_back_in_time_cancels_the_claim() {
        let t0 = Instant::now();
        let mut m = started(t0);
        m.attach("alice", t0).unwrap();
        m.attach("bob", t0).unwrap();
        play_all(&mut m, &["e2e4", "e7e5"], t0);
        m.detach("bob", t0 + secs(10));
        m.attach("bob", t0 + secs(40)).unwrap();
        assert!(!m.snapshot(t0 + secs(200)).can_claim(Color::White));
        assert_eq!(
            m.apply("alice", Action::ClaimAbandon, t0 + secs(200)),
            Err(MatchError::CannotClaim)
        );
    }

    #[test]
    fn a_second_open_tab_keeps_a_player_present() {
        let t0 = Instant::now();
        let mut m = started(t0);
        m.attach("bob", t0).unwrap();
        m.attach("bob", t0).unwrap();
        m.detach("bob", t0 + secs(5));
        assert!(m.snapshot(t0 + secs(5)).is_connected(Color::Black));
        m.detach("bob", t0 + secs(6));
        assert!(!m.snapshot(t0 + secs(6)).is_connected(Color::Black));
        assert_eq!(m.gone_since[1], Some(t0 + secs(6)));
    }

    #[test]
    fn claiming_before_any_move_cancels_the_match_instead_of_awarding_it() {
        let t0 = Instant::now();
        let mut m = started(t0);
        // A long first-move allowance, so that it is the claim that ends the match and not the first-move timeout.
        m.timing.first_move = secs(600);
        m.attach("alice", t0).unwrap();
        m.attach("bob", t0).unwrap();
        m.detach("bob", t0);
        m.apply("alice", Action::ClaimAbandon, t0 + secs(30))
            .unwrap_err();
        m.apply("alice", Action::ClaimAbandon, t0 + secs(60))
            .unwrap();
        assert_eq!(m.status(), MatchStatus::Aborted);
        assert!(m.snapshot(t0 + secs(60)).result.is_none());
    }

    #[test]
    fn the_next_deadline_includes_the_moment_a_claim_becomes_possible() {
        let t0 = Instant::now();
        let mut m = unlimited(t0);
        m.attach("alice", t0).unwrap();
        m.attach("bob", t0).unwrap();
        play_all(&mut m, &["e2e4", "e7e5"], t0);
        assert_eq!(m.next_deadline(t0), None);
        m.detach("bob", t0 + secs(5));
        assert_eq!(m.next_deadline(t0 + secs(5)), Some(t0 + secs(65)));
        // Once it has passed, there is nothing more to wake up for.
        assert_eq!(m.next_deadline(t0 + secs(65)), None);
    }
}

/// The actor, with time that only moves when every task is idle (`start_paused`). A "five minute" wait takes no time.
#[cfg(test)]
mod actor_tests {
    use super::*;
    use crate::config::Config;

    fn person(name: &str) -> Principal {
        Principal {
            subject: name.into(),
            name: Some(name.into()),
        }
    }

    fn registry() -> MatchRegistry {
        MatchRegistry::volatile(&Config::default().matches)
    }

    fn five_minutes() -> Option<TimeControl> {
        Some(TimeControl {
            initial_ms: 300_000,
            increment_ms: 0,
        })
    }

    async fn two_moves(handle: &MatchHandle) {
        handle
            .act(
                "alice",
                Action::Move {
                    uci: "e2e4".into(),
                    ply: 0,
                },
            )
            .await
            .unwrap();
        handle
            .act(
                "bob",
                Action::Move {
                    uci: "e7e5".into(),
                    ply: 1,
                },
            )
            .await
            .unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn a_clock_runs_out_with_nobody_doing_anything() {
        let registry = registry();
        let handle = registry.create(&person("alice"), Some(Color::White), five_minutes());
        assert_eq!(handle.snapshot().status, MatchStatus::Waiting);
        handle.join(person("bob")).await.unwrap();
        two_moves(&handle).await;
        assert_eq!(handle.snapshot().running, Some(Color::White));

        let mut feed = handle.watch();
        feed.mark_unchanged();
        tokio::time::sleep(Duration::from_secs(299)).await;
        assert_eq!(handle.snapshot().status, MatchStatus::InProgress);
        // The watcher hears of the flag falling without having asked.
        tokio::time::timeout(Duration::from_secs(5), feed.changed())
            .await
            .expect("the match was published when the clock ran out")
            .unwrap();
        let s = handle.snapshot();
        assert_eq!(s.status, MatchStatus::Finished);
        assert_eq!(s.result.unwrap().reason, Termination::Timeout);
        assert_eq!(
            handle
                .act("alice", Action::Resign)
                .await
                .unwrap_err()
                .code(),
            "MATCH_OVER"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn the_published_clock_counts_down_as_time_passes() {
        let registry = registry();
        let handle = registry.create(&person("alice"), Some(Color::White), five_minutes());
        handle.join(person("bob")).await.unwrap();
        two_moves(&handle).await;
        let s = handle.snapshot();
        let start = Instant::now();
        assert_eq!(s.clock_at(Color::White, start), Some(300_000));
        tokio::time::sleep(Duration::from_secs(20)).await;
        // The snapshot was taken 20 seconds ago and still answers correctly for now.
        assert_eq!(
            s.clock_at(Color::White, Instant::now()),
            Some(280_000),
            "White's clock is running"
        );
        assert_eq!(s.clock_at(Color::Black, Instant::now()), Some(300_000));
    }

    #[tokio::test(start_paused = true)]
    async fn losing_the_connection_opens_a_claim_after_the_grace_period() {
        let registry = registry();
        let handle = registry.create(&person("alice"), Some(Color::White), None);
        handle.join(person("bob")).await.unwrap();
        let _alice = handle.attach("alice").await.unwrap();
        let bob = handle.attach("bob").await.unwrap();
        two_moves(&handle).await;
        assert!(handle.snapshot().is_connected(Color::Black));

        // Bob's connection dies. Nobody tells the match anything but the guard being dropped.
        let mut feed = handle.watch();
        feed.mark_unchanged();
        drop(bob);
        tokio::time::timeout(Duration::from_secs(1), feed.changed())
            .await
            .unwrap()
            .unwrap();
        let s = handle.snapshot();
        assert!(!s.is_connected(Color::Black));
        assert!(!s.can_claim(Color::White));

        feed.mark_unchanged();
        tokio::time::timeout(Duration::from_secs(120), feed.changed())
            .await
            .expect("the match announces the moment the claim opens")
            .unwrap();
        assert!(handle.snapshot().can_claim(Color::White));
        handle.act("alice", Action::ClaimAbandon).await.unwrap();
        assert_eq!(
            handle.snapshot().result.unwrap().reason,
            Termination::Abandonment
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_stranger_cannot_attach_and_an_unjoined_match_expires() {
        let registry = registry();
        let handle = registry.create(&person("alice"), None, None);
        assert!(matches!(
            handle.attach("mallory").await,
            Err(MatchError::NotAPlayer)
        ));
        tokio::time::sleep(Duration::from_secs(1801)).await;
        assert_eq!(handle.snapshot().status, MatchStatus::Aborted);
        assert!(
            registry
                .find(&handle.snapshot().id)
                .await
                .unwrap()
                .is_some()
        );
        assert!(registry.find("nope").await.unwrap().is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn random_colours_give_both_players_a_seat() {
        let registry = registry();
        let mut seen = std::collections::HashSet::new();
        for _ in 0..40 {
            let handle = registry.create(&person("alice"), None, None);
            seen.insert(handle.snapshot().white.is_some());
        }
        assert_eq!(
            seen.len(),
            2,
            "alice is sometimes White and sometimes Black"
        );
    }
}
