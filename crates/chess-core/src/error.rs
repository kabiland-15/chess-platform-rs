use thiserror::Error;

/// Everything that can go wrong in the rules layer. Each variant's text is the message shown to a user.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ChessError {
    /// The FEN text is malformed.
    #[error("{0}")]
    InvalidFen(String),

    /// A sandbox setup is malformed (a square that does not exist, two pieces on one square).
    #[error("{0}")]
    InvalidSetup(String),

    /// The position is not legal, so the requested operation cannot run. Carries every reason.
    #[error("The position is not legal: {}", .reasons.join(" "))]
    IllegalPosition { reasons: Vec<String> },

    /// The move is malformed or not legal in the position. Carries the legal UCI moves.
    #[error("{message}")]
    IllegalMove {
        uci: String,
        message: String,
        legal_moves: Vec<String>,
    },
}

pub type Result<T> = std::result::Result<T, ChessError>;
