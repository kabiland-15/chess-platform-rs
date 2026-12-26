//! The chess coach.
//!
//! This crate holds what the coach *decides*: how a finished game is evaluated and summarised, which games are worth the
//! engine's time, how a background job is retried. It does no I/O of its own. Everything it needs from outside comes
//! through the traits in [`ports`]: [`EvalSource`] (an engine) and [`CoachStore`] (a database). The server implements both,
//! the tests implement both with a few lines, and a separate service could implement them again without this code changing.
//!
//! What it does not do: it never plays a move, never decides a result, and never sees a game that is still being played.

pub mod analysis;
pub mod classify;
pub mod counters;
pub mod job;
pub mod lesson;
pub mod motifs;
pub mod pgn;
pub mod plan;
pub mod ports;
pub mod stats;
pub mod style;
pub mod summary;
pub mod weakness;
pub mod winprob;
pub mod worker;

pub use analysis::{PlyEval, analyse};

/// The FENs of a game's positions, from the start. For callers that want to name a position by its place in the game.
pub fn analysis_positions(start_fen: &str, moves: &[String]) -> Vec<String> {
    let moves: Vec<ports::SourceMove> = moves
        .iter()
        .map(|u| ports::SourceMove {
            uci: u.clone(),
            think_ms: None,
        })
        .collect();
    analysis::positions(start_fen, &moves)
        .map(|all| all.iter().map(|p| p.fen()).collect())
        .unwrap_or_default()
}
pub use classify::{CLASSIFIER_VERSION, Classified, Finding, GameFeatures, Role, Tag, classify};
pub use job::{ANALYSIS_VERSION, MAX_ATTEMPTS, retry_delay};
pub use ports::{
    AnalysisRecord, Classification, CoachStatus, CoachStore, Discovery, EvalError, EvalSource,
    GameRef, GameSource, Job, NewJob, QueueStats, SourceMove, StoreError, StoreResult,
};
pub use summary::{GameSummary, SideSummary, summarise};
pub use worker::{RunOutcome, Worker, WorkerConfig};
