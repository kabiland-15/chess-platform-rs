//! The only crate that starts Stockfish.
//!
//! * [`StockfishEngine`]: one long-lived process, UCI over stdin and stdout, one queue. A search is either started or
//!   rejected as busy, a process that dies is restarted once, and a caller that goes away cancels its search.
//! * [`EngineLanes`]: three of those (play, analysis, review) behind one [`ChessEngine`], so a deep analysis never
//!   holds up a player's move.
//!
//! Everything chess-shaped (positions, SAN, scores) comes from `chess-core`.

mod error;
mod info;
mod lanes;
mod model;
mod stockfish;

use async_trait::async_trait;

pub use error::{EngineError, EngineStatus, FIX_COMMAND};
pub use info::{Info, parse_info};
pub use lanes::EngineLanes;
pub use model::{
    EngineLine, EngineSettings, Lane, PositionSpec, SearchLimit, SearchRequest, SearchResult,
};
pub use stockfish::StockfishEngine;

/// What the rest of the platform may ask of an engine. Implementations own their process; callers never see it.
#[async_trait]
pub trait ChessEngine: Send + Sync {
    /// Runs one search. Searches on one process are queued and never overlap.
    async fn search(&self, request: SearchRequest) -> Result<SearchResult, EngineError>;

    /// Asks the engine whether it is alive. Never fails: a problem is reported as [`EngineStatus::Down`].
    async fn status(&self) -> EngineStatus;

    /// Full-strength analysis of a FEN, on the analysis lane.
    async fn analyse(
        &self,
        fen: &str,
        depth: u32,
        multi_pv: u32,
    ) -> Result<SearchResult, EngineError> {
        self.search(SearchRequest::analysis(fen, depth, multi_pv)?)
            .await
    }
}
