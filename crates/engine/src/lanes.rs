use std::sync::Arc;

use async_trait::async_trait;

use crate::ChessEngine;
use crate::error::{EngineError, EngineStatus};
use crate::model::{Lane, SearchRequest, SearchResult};
use crate::stockfish::StockfishEngine;

/// Stockfish processes behind one [`ChessEngine`]. A search runs on the process for its [`Lane`], so a long analysis
/// can never hold up the reply a player is waiting for, and the automatic review of every move can never hold up
/// either. Each process still owns its own queue.
pub struct EngineLanes {
    play: Arc<StockfishEngine>,
    analysis: Arc<StockfishEngine>,
    review: Arc<StockfishEngine>,
}

impl EngineLanes {
    /// Without a dedicated review engine, review searches share the analysis engine.
    pub fn new(
        play: StockfishEngine,
        analysis: StockfishEngine,
        review: Option<StockfishEngine>,
    ) -> EngineLanes {
        let analysis = Arc::new(analysis);
        EngineLanes {
            play: Arc::new(play),
            review: review.map_or_else(|| analysis.clone(), Arc::new),
            analysis,
        }
    }

    /// Each distinct process once, play first.
    fn processes(&self) -> Vec<&Arc<StockfishEngine>> {
        let mut all = vec![&self.play];
        for engine in [&self.analysis, &self.review] {
            if !all.iter().any(|seen| Arc::ptr_eq(seen, engine)) {
                all.push(engine);
            }
        }
        all
    }

    /// Starts every process now. All are always tried, so one failure does not hide another.
    /// Returns the first failure, if any.
    pub async fn start(&self) -> Result<(), EngineError> {
        let mut first = None;
        for engine in self.processes() {
            if let Err(e) = engine.start().await {
                first.get_or_insert(e);
            }
        }
        first.map_or(Ok(()), Err)
    }

    /// Stops every process.
    pub async fn close(&self) {
        for engine in self.processes() {
            engine.close().await;
        }
    }
}

#[async_trait]
impl ChessEngine for EngineLanes {
    async fn search(&self, request: SearchRequest) -> Result<SearchResult, EngineError> {
        match request.lane {
            Lane::Play => self.play.search(request).await,
            Lane::Analysis => self.analysis.search(request).await,
            Lane::Review => self.review.search(request).await,
        }
    }

    /// Down if any process is down. Busy only when the play lane is busy, because that is the one players wait on.
    /// A running analysis or review is normal, so those lanes are only probed while they are idle.
    async fn status(&self) -> EngineStatus {
        let play = self.play.status().await;
        if play.is_down() {
            return play;
        }
        for other in self.processes() {
            if Arc::ptr_eq(other, &self.play) || other.has_pending_searches() {
                continue;
            }
            if let EngineStatus::Down { message } = other.status().await {
                return EngineStatus::Down {
                    message: format!("The {} engine is down: {message}", other.name()),
                };
            }
        }
        play
    }
}
