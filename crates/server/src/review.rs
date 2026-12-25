//! The automatic analysis of every move.
//!
//! After a game changes, a background pass searches every position of it that has not been searched yet, one line at a
//! fixed depth, on the review engine. Nobody waits for it: the game and its moves are never held up, and the results
//! appear in the game as they arrive.
//!
//! Results are stored by position (FEN), so they stay valid whatever the game does meanwhile. A pass looks at the game
//! again before every search, so a move made while it runs is picked up, and a position that left the game (after an
//! undo, say) is simply not searched. Newest positions go first, so the current position is scored soonest.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use engine::{ChessEngine, EngineError, Lane, PositionSpec, SearchLimit, SearchRequest};

use crate::domain::{GameCell, GameSnapshot, PositionEval, is_over, position_fens};

const BUSY_RETRIES: u32 = 5;
const BUSY_PAUSE: Duration = Duration::from_secs(2);

/// Whether the automatic review is working on a game, and why it stopped if it did.
///
/// Two calls decide everything and each is atomic, so a move that arrives just as a pass is finishing can never be
/// missed and the flag can never be left on with nobody working:
///
/// * [`request`](Self::request): "something changed". Returns true if the caller must start a pass. If one is already
///   running it is told to go round once more instead.
/// * [`continue_or_stop`](Self::continue_or_stop): called by the pass when it finds nothing left to do. Returns true if
///   a change was requested in the meantime (go round again), otherwise marks the review as no longer running.
#[derive(Default)]
pub struct ReviewState {
    passes: Mutex<Passes>,
    running: AtomicBool,
    error: Mutex<Option<String>>,
}

#[derive(Default)]
struct Passes {
    active: bool,
    again: bool,
}

impl ReviewState {
    /// True when no pass was active, so the caller now owns a new one and must start it.
    pub fn request(&self) -> bool {
        let mut passes = self.passes.lock().expect("review state");
        if passes.active {
            passes.again = true;
            return false;
        }
        passes.active = true;
        passes.again = false;
        self.running.store(true, Ordering::SeqCst);
        true
    }

    /// True when the pass should look at the game once more, false when it is finished.
    pub fn continue_or_stop(&self) -> bool {
        let mut passes = self.passes.lock().expect("review state");
        if passes.again {
            passes.again = false;
            return true;
        }
        passes.active = false;
        self.running.store(false, Ordering::SeqCst);
        false
    }

    /// The pass could not continue (the engine is down, say). The next change starts a new pass.
    pub fn fail(&self, message: Option<String>) {
        let mut passes = self.passes.lock().expect("review state");
        passes.active = false;
        passes.again = false;
        self.running.store(false, Ordering::SeqCst);
        *self.error.lock().expect("review error") = message;
    }

    /// A search succeeded, so an earlier error no longer applies.
    pub fn clear_error(&self) {
        *self.error.lock().expect("review error") = None;
    }

    pub fn running(&self) -> bool {
        self.running.load(Ordering::SeqCst)
    }

    pub fn error(&self) -> Option<String> {
        self.error.lock().expect("review error").clone()
    }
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

    /// Tells the review that the game changed. A pass starts if none is running, and the game is marked as under review
    /// at once, so a snapshot taken right after this call already says so. Returns immediately.
    ///
    /// Returns true when the game is under review, false when the review is switched off.
    pub fn schedule(self: &Arc<Self>, cell: &Arc<GameCell>) -> bool {
        if !logbook::branch!("review.enabled", self.enabled) {
            return false;
        }
        if logbook::branch!("review.start_a_pass", cell.review.request()) {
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

    async fn run(&self, cell: Arc<GameCell>) {
        logbook::job!(debug, "review", "pass started");
        loop {
            if let Err(e) = self.search_what_is_missing(&cell).await {
                logbook::job!(warn, "review", "pass stopped: {e}");
                cell.review
                    .fail(Some(format!("Automatic analysis could not run. {e}")));
                return;
            }
            if !cell.review.continue_or_stop() {
                logbook::job!(debug, "review", "pass finished");
                return;
            }
        }
    }

    /// Searches the game's unsearched positions, newest first, until none is left.
    async fn search_what_is_missing(&self, cell: &GameCell) -> Result<(), EngineError> {
        let mut busy = 0;
        loop {
            let Some(fen) = self.next_position(cell).await else {
                return Ok(());
            };
            let eval = match self.search(&fen).await {
                Ok(eval) => eval,
                Err(EngineError::Busy { .. }) if busy < BUSY_RETRIES => {
                    busy += 1;
                    tokio::time::sleep(BUSY_PAUSE).await;
                    continue;
                }
                Err(e) => return Err(e),
            };
            busy = 0;
            cell.game.lock().await.record_eval(fen, eval);
            cell.review.clear_error();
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
    async fn next_position(&self, cell: &GameCell) -> Option<String> {
        let snapshot = cell.snapshot().await;
        self.first_missing(&snapshot)
    }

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_request_while_a_pass_runs_makes_it_go_round_once_more() {
        let state = ReviewState::default();
        assert!(state.request(), "the first request starts a pass");
        assert!(state.running());
        assert!(
            !state.request(),
            "a pass is running: it is told to go round again"
        );
        assert!(state.continue_or_stop(), "it goes round once more");
        assert!(!state.continue_or_stop(), "then it stops");
        assert!(!state.running());
        assert!(state.request(), "and the next change starts a new pass");
    }

    #[test]
    fn a_failed_pass_clears_the_flag_and_remembers_why() {
        let state = ReviewState::default();
        assert!(state.request());
        state.fail(Some("the engine is down".into()));
        assert!(!state.running());
        assert_eq!(state.error().as_deref(), Some("the engine is down"));
        assert!(state.request(), "the next change tries again");
        state.clear_error();
        assert_eq!(state.error(), None);
    }
}
