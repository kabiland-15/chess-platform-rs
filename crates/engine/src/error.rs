use thiserror::Error;

/// The command that fixes a missing `STOCKFISH_PATH`. Shown in logs, in the health check and in every engine error.
pub const FIX_COMMAND: &str = "export STOCKFISH_PATH=\"$(command -v stockfish)\"";

/// What can go wrong with the engine. Never raised for chess-rule problems.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum EngineError {
    /// `STOCKFISH_PATH` is not set. The message is the exact command the user must run.
    #[error(
        "STOCKFISH_PATH is not set, so Stockfish cannot start. Install it (macOS: brew install stockfish), run this \
         command in the shell that starts the server, then restart the server: {FIX_COMMAND}"
    )]
    NotConfigured,

    /// The engine could not be started, or stopped answering even after one restart.
    #[error("{0}")]
    Unavailable(String),

    /// A search waited too long for its turn and was never started. Nothing is wrong with the engine: it is working
    /// through other searches. The API answers 503 with `Retry-After`.
    #[error("{message}")]
    Busy {
        message: String,
        retry_after_secs: u32,
    },

    /// The request itself was not valid (a skill level out of range, a position that is not legal).
    #[error("{0}")]
    Invalid(String),
}

/// What a health check found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EngineStatus {
    /// The process answered `isready`.
    Up { name: String },
    /// It is working on a search and the queue was not free in time.
    Busy { message: String },
    /// It is not configured, cannot start, or stopped answering.
    Down { message: String },
}

impl EngineStatus {
    pub fn is_up(&self) -> bool {
        matches!(self, EngineStatus::Up { .. })
    }

    pub fn is_busy(&self) -> bool {
        matches!(self, EngineStatus::Busy { .. })
    }

    pub fn is_down(&self) -> bool {
        matches!(self, EngineStatus::Down { .. })
    }

    /// The explanation, or "The engine answered isready." for a healthy one.
    pub fn message(&self) -> String {
        match self {
            EngineStatus::Up { .. } => "The engine answered isready.".to_string(),
            EngineStatus::Busy { message } | EngineStatus::Down { message } => message.clone(),
        }
    }
}
