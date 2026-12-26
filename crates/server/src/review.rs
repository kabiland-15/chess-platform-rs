//! The automatic analysis of every move.
//!
//! After a game changes, a background pass searches every position of it that has not been searched yet, one line at a
//! fixed depth, on the review engine. Nobody waits for it: the game and its moves are never held up, and the results
//! appear in the game as they arrive.
//!
//! Results are stored by position (FEN), so they stay valid whatever the game does meanwhile. A pass looks at the game
//! again before every search, so a move made while it runs is picked up, and a position that left the game (after an
//! undo, say) is simply not searched. Newest positions go first, so the current position is scored soonest.

use std::sync::Arc;
use std::time::Duration;

use engine::{ChessEngine, EngineError, Lane, PositionSpec, SearchLimit, SearchRequest};

use crate::domain::{GameCell, GameSnapshot, PositionEval, is_over, position_fens};
use crate::saved;
use crate::store::StoreError;

const BUSY_RETRIES: u32 = 5;
const BUSY_PAUSE: Duration = Duration::from_secs(2);

/// Why a pass stopped early.
#[derive(Debug, thiserror::Error)]
enum PassError {
    #[error("{0}")]
    Engine(#[from] EngineError),
    #[error("{0}")]
    Store(#[from] StoreError),
}

fn now() -> chrono::NaiveDateTime {
    chrono::Utc::now().naive_utc()
}

pub struct ReviewService {
    engine: Arc<dyn ChessEngine>,
    enabled: bool,
    depth: u32,
}

impl ReviewService {
    pub fn new(engine: Arc<dyn ChessEngine>, enabled: bool, depth: u32) -> ReviewService {
        ReviewService {
            engine,
            enabled,
            depth,
        }
    }

    /// Tells the review that the game changed. A pass starts if none holds the game, and the game is marked as under
    /// review at once, so a snapshot taken right after this call already says so. Does not wait for the pass.
    ///
    /// Returns true when the game is under review, false when the review is switched off or cannot be recorded.
    pub async fn schedule(self: &Arc<Self>, cell: &Arc<GameCell>) -> bool {
        if !logbook::branch!("review.enabled", self.enabled) {
            return false;
        }
        let start = match cell.store.review_request(&cell.id, now()).await {
            Ok(start) => start,
            Err(e) => {
                tracing::warn!("Could not start the review of game {}: {e}", cell.id);
                return false;
            }
        };
        if logbook::branch!("review.start_a_pass", start) {
            use tracing::Instrument;
            let service = self.clone();
            let cell = cell.clone();
            // One id for the pass, shared by its lines in the jobs log and its searches in the engine log.
            tokio::spawn(
                async move { service.run(cell).await }
                    .instrument(logbook::scope(&logbook::new_id())),
            );
        }
        true
    }

    /// For a game that was only read: starts a pass if positions are unsearched and none is running or has failed (a
    /// server that stopped half way, say).
    pub async fn resume(self: &Arc<Self>, cell: &Arc<GameCell>, game: &GameSnapshot) {
        if self.enabled
            && !game.review_running
            && game.review_error.is_none()
            && self.first_missing(game).is_some()
        {
            self.schedule(cell).await;
        }
    }

    async fn run(&self, cell: Arc<GameCell>) {
        logbook::job!(debug, "review", "pass started");
        loop {
            let more = match self.search_what_is_missing(&cell).await {
                Ok(()) => cell
                    .store
                    .review_continue(&cell.id, now())
                    .await
                    .map_err(PassError::from),
                Err(e) => Err(e),
            };
            match more {
                Ok(true) => {}
                Ok(false) => {
                    logbook::job!(debug, "review", "pass finished");
                    return;
                }
                Err(e) => {
                    logbook::job!(warn, "review", "pass stopped: {e}");
                    let message = format!("Automatic analysis could not run. {e}");
                    if let Err(e) = cell.store.review_fail(&cell.id, &message).await {
                        // The hold lapses by itself.
                        logbook::job!(warn, "review", "could not record why: {e}");
                    }
                    return;
                }
            }
        }
    }

    /// Searches the game's unsearched positions, newest first, until none is left.
    async fn search_what_is_missing(&self, cell: &GameCell) -> Result<(), PassError> {
        let mut busy = 0;
        loop {
            let Some(game) = cell.latest().await? else {
                return Ok(());
            };
            let Some(fen) = self.first_missing(&game) else {
                return Ok(());
            };
            let eval = match self.search(&fen).await {
                Ok(eval) => eval,
                Err(EngineError::Busy { .. }) if busy < BUSY_RETRIES => {
                    busy += 1;
                    tokio::time::sleep(BUSY_PAUSE).await;
                    cell.store.review_progress(&cell.id, now()).await?;
                    continue;
                }
                Err(e) => return Err(e.into()),
            };
            busy = 0;
            cell.store
                .save_eval(&cell.id, &fen, &saved::write_eval(&eval))
                .await?;
            cell.store.review_progress(&cell.id, now()).await?;
        }
    }

    async fn search(&self, fen: &str) -> Result<PositionEval, EngineError> {
        let request = SearchRequest::new(
            PositionSpec::fen(fen),
            20,
            1,
            SearchLimit::Depth(self.depth),
            Lane::Review,
        )?;
        let result = self.engine.search(request).await?;
        let Some(line) = result.lines.into_iter().next() else {
            return Ok(PositionEval::empty(self.depth));
        };
        let best = result.best_move_uci.or_else(|| line.uci.first().cloned());
        Ok(PositionEval {
            line: Some(line),
            best_uci: best,
            depth: self.depth,
        })
    }

    /// The newest position of the game that still needs a search, or `None` when there is none.
    fn first_missing(&self, game: &GameSnapshot) -> Option<String> {
        // An illegal sandbox position is never searched.
        if !chess_core::Position::from_fen(&game.start_fen).is_ok_and(|p| p.is_legal()) {
            return None;
        }
        position_fens(game).into_iter().rev().find(|fen| {
            let have = game.evals.get(fen).is_some_and(|e| e.depth >= self.depth);
            !have && !is_over(fen)
        })
    }
}
