//! Chess rules for the platform: FEN, UCI and SAN, legality of a position, results, and move grading.
//!
//! No engine and no I/O live here. Move generation, castling, en passant, promotion, check detection and SAN come
//! from the `shakmaty` crate. This crate adds what the platform needs on top: a position that may be *illegal* (a
//! sandbox board can hold any arrangement) with every reason spelled out, game results, and the grading of a move
//! from engine scores.

mod board;
mod error;
mod position;
pub mod score;
mod types;

pub use board::{Board, Man, piece_value};
pub use error::{ChessError, Result};
pub use position::{EMPTY_FEN, MoveOutcome, Position, START_FEN};
pub use score::{MoveClassification, Score};
pub use types::{
    Castling, Color, GameResult, Outcome, PiecePlacement, PieceType, SetupSpec, Termination,
};
