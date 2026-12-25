//! Evaluating every position of a finished game.
//!
//! One search per position, shared by both sides: what a move cost is the evaluation before it minus the evaluation after
//! it, and the evaluation after it is simply the next position's search. A game of N moves therefore costs N+1 searches
//! (fewer when it ends: a checkmate or a draw by the rules is not searched, it is known).

use async_trait::async_trait;
use chess_core::score::MATE_VALUE;
use chess_core::{Color, Position, Termination};
use serde::{Deserialize, Serialize};

use crate::ports::{EvalError, EvalSource, SourceMove};

/// The engine's opinion of one position.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlyEval {
    /// The evaluation from **White's** point of view, as a single number (`chess_core::score::value`): centipawns, or a
    /// very large number for a forced mate (the nearer the mate, the larger).
    #[serde(rename = "v")]
    pub value: i32,
    /// The engine's best move in the position, if it gave one.
    #[serde(rename = "b", default, skip_serializing_if = "Option::is_none")]
    pub best: Option<String>,
    /// How deep it looked. 0 for a position that needed no search because the game was over there.
    #[serde(rename = "d")]
    pub depth: u32,
}

impl PlyEval {
    /// A position where the game has ended: no search, no best move.
    fn over(value: i32) -> PlyEval {
        PlyEval {
            value,
            best: None,
            depth: 0,
        }
    }
}

/// Why a game could not be analysed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AnalyseError {
    /// The engine could not be used. Try again later.
    #[error(transparent)]
    Engine(#[from] EvalError),
    /// The stored moves do not replay. Trying again will not help.
    #[error("the game cannot be replayed: {0}")]
    Unreadable(String),
    /// The job was taken over by somebody else while this worker was busy.
    #[error("the job is no longer this worker's")]
    Lost,
}

/// Told how far the analysis has got, now and then. Returning false means "stop: this is no longer yours to do".
#[async_trait]
pub trait Progress: Send + Sync {
    async fn saved(&self, so_far: &[PlyEval]) -> bool;
}

/// Nobody is watching.
pub struct Unwatched;

#[async_trait]
impl Progress for Unwatched {
    async fn saved(&self, _: &[PlyEval]) -> bool {
        true
    }
}

/// How often (in positions) progress is reported.
const REPORT_EVERY: usize = 8;

/// The positions of a game: the start, and the one after each move.
pub fn positions(start_fen: &str, moves: &[SourceMove]) -> Result<Vec<Position>, AnalyseError> {
    let mut position =
        Position::from_fen(start_fen).map_err(|e| AnalyseError::Unreadable(e.to_string()))?;
    if !position.is_legal() {
        return Err(AnalyseError::Unreadable(
            "the start position is not legal".into(),
        ));
    }
    let mut all = Vec::with_capacity(moves.len() + 1);
    for m in moves {
        let played = position
            .play(&m.uci)
            .map_err(|e| AnalyseError::Unreadable(format!("{}: {e}", m.uci)))?;
        all.push(position);
        position = played.after;
    }
    all.push(position);
    Ok(all)
}

/// The value of a position where the game is over, from White's point of view.
fn ended(position: &Position) -> Option<i32> {
    let result = position.result()?;
    Some(match result.reason {
        Termination::Checkmate => {
            // The side to move is the one that has been mated.
            if position.turn() == Color::White {
                -MATE_VALUE
            } else {
                MATE_VALUE
            }
        }
        _ => 0,
    })
}

/// Evaluates every position of the game. `have` is what an earlier attempt already got through (it is checked against the
/// game and dropped if it does not fit); the search carries on from there. The result has `moves.len() + 1` entries.
pub async fn analyse(
    start_fen: &str,
    moves: &[SourceMove],
    source: &dyn EvalSource,
    depth: u32,
    mut have: Vec<PlyEval>,
    progress: &dyn Progress,
) -> Result<Vec<PlyEval>, AnalyseError> {
    let all = positions(start_fen, moves)?;
    if have.len() > all.len() {
        have.clear();
    }
    let mut done = have;
    let mut since_report = 0;
    for position in all.iter().skip(done.len()) {
        let eval = match ended(position) {
            Some(value) => PlyEval::over(value),
            None => source.evaluate(&position.fen(), depth).await?,
        };
        done.push(eval);
        since_report += 1;
        if since_report >= REPORT_EVERY && done.len() < all.len() {
            since_report = 0;
            if !progress.saved(&done).await {
                return Err(AnalyseError::Lost);
            }
        }
    }
    Ok(done)
}

#[cfg(test)]
pub(crate) mod fake {
    use std::collections::HashMap;
    use std::sync::Mutex;

    use super::*;

    /// An engine that knows a few positions by their first four FEN fields and says 0 for the rest. Counts its searches.
    pub struct Scripted {
        known: HashMap<String, (i32, Option<String>)>,
        pub searches: Mutex<Vec<String>>,
        pub fail_after: Mutex<Option<usize>>,
    }

    impl Scripted {
        pub fn new() -> Scripted {
            Scripted {
                known: HashMap::new(),
                searches: Mutex::new(Vec::new()),
                fail_after: Mutex::new(None),
            }
        }
    }

    fn key(fen: &str) -> String {
        fen.split(' ').take(4).collect::<Vec<_>>().join(" ")
    }

    #[async_trait]
    impl EvalSource for Scripted {
        async fn evaluate(&self, fen: &str, depth: u32) -> Result<PlyEval, EvalError> {
            let mut searches = self.searches.lock().unwrap();
            if let Some(limit) = *self.fail_after.lock().unwrap()
                && searches.len() >= limit
            {
                return Err(EvalError::Unavailable("the engine stopped".into()));
            }
            searches.push(fen.to_string());
            let (value, best) = self.known.get(&key(fen)).cloned().unwrap_or((0, None));
            Ok(PlyEval { value, best, depth })
        }

        fn name(&self) -> String {
            "scripted".into()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::fake::Scripted;
    use super::*;
    use chess_core::START_FEN;

    fn moves(list: &[&str]) -> Vec<SourceMove> {
        list.iter()
            .map(|u| SourceMove {
                uci: u.to_string(),
                think_ms: None,
            })
            .collect()
    }

    #[tokio::test]
    async fn every_position_is_searched_once() {
        let engine = Scripted::new();
        let evals = analyse(
            START_FEN,
            &moves(&["e2e4", "e7e5", "g1f3"]),
            &engine,
            12,
            vec![],
            &Unwatched,
        )
        .await
        .unwrap();
        assert_eq!(evals.len(), 4, "the start and one after each move");
        assert_eq!(engine.searches.lock().unwrap().len(), 4);
        assert!(evals.iter().all(|e| e.depth == 12));
    }

    #[tokio::test]
    async fn a_game_that_ends_in_mate_does_not_search_the_final_position() {
        // Fool's mate: Black mates White.
        let engine = Scripted::new();
        let evals = analyse(
            START_FEN,
            &moves(&["f2f3", "e7e5", "g2g4", "d8h4"]),
            &engine,
            10,
            vec![],
            &Unwatched,
        )
        .await
        .unwrap();
        assert_eq!(evals.len(), 5);
        assert_eq!(engine.searches.lock().unwrap().len(), 4);
        let last = evals.last().unwrap();
        assert_eq!(
            last.value, -MATE_VALUE,
            "White has been mated: bad for White"
        );
        assert_eq!(last.depth, 0);
    }

    #[tokio::test]
    async fn work_already_done_is_not_done_again() {
        let engine = Scripted::new();
        let first = analyse(
            START_FEN,
            &moves(&["e2e4", "e7e5"]),
            &engine,
            12,
            vec![],
            &Unwatched,
        )
        .await
        .unwrap();
        let again_engine = Scripted::new();
        let resumed = analyse(
            START_FEN,
            &moves(&["e2e4", "e7e5", "g1f3"]),
            &again_engine,
            12,
            first.clone(),
            &Unwatched,
        )
        .await
        .unwrap();
        assert_eq!(&resumed[..3], &first[..]);
        assert_eq!(
            again_engine.searches.lock().unwrap().len(),
            1,
            "only the new position"
        );
    }

    #[tokio::test]
    async fn an_engine_that_stops_halfway_is_an_error_not_a_short_result() {
        let engine = Scripted::new();
        *engine.fail_after.lock().unwrap() = Some(2);
        let err = analyse(
            START_FEN,
            &moves(&["e2e4", "e7e5", "g1f3"]),
            &engine,
            12,
            vec![],
            &Unwatched,
        )
        .await
        .unwrap_err();
        assert!(
            matches!(err, AnalyseError::Engine(EvalError::Unavailable(_))),
            "{err:?}"
        );
    }

    #[tokio::test]
    async fn a_game_that_cannot_be_replayed_is_unreadable() {
        let engine = Scripted::new();
        let err = analyse(
            START_FEN,
            &moves(&["e2e5"]),
            &engine,
            12,
            vec![],
            &Unwatched,
        )
        .await
        .unwrap_err();
        assert!(matches!(err, AnalyseError::Unreadable(_)), "{err:?}");
        assert!(engine.searches.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_checkpoint_from_a_different_game_is_dropped() {
        let engine = Scripted::new();
        let too_long = vec![PlyEval::over(0); 10];
        let evals = analyse(
            START_FEN,
            &moves(&["e2e4"]),
            &engine,
            12,
            too_long,
            &Unwatched,
        )
        .await
        .unwrap();
        assert_eq!(evals.len(), 2);
    }

    struct Stops;
    #[async_trait]
    impl Progress for Stops {
        async fn saved(&self, _: &[PlyEval]) -> bool {
            false
        }
    }

    #[tokio::test]
    async fn a_worker_that_lost_its_job_stops() {
        let engine = Scripted::new();
        let list: Vec<&str> = [
            "e2e4", "e7e5", "g1f3", "b8c6", "f1c4", "g8f6", "d2d3", "f8c5", "c2c3", "d7d6",
        ]
        .to_vec();
        let err = analyse(START_FEN, &moves(&list), &engine, 12, vec![], &Stops)
            .await
            .unwrap_err();
        assert_eq!(err, AnalyseError::Lost);
        assert!(
            engine.searches.lock().unwrap().len() <= 8,
            "it stopped at the first report"
        );
    }

    #[test]
    fn evaluations_are_stored_compactly() {
        let e = PlyEval {
            value: 34,
            best: Some("e2e4".into()),
            depth: 12,
        };
        assert_eq!(
            serde_json::to_string(&e).unwrap(),
            r#"{"v":34,"b":"e2e4","d":12}"#
        );
        let over = PlyEval::over(0);
        assert_eq!(serde_json::to_string(&over).unwrap(), r#"{"v":0,"d":0}"#);
    }
}
