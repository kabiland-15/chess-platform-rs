//! The coach's way to the engine: [`EvalSource`] over the server's [`ChessEngine`].
//!
//! The coach asks for one line per position, at a fixed depth, on the review lane. That lane is one thread and a small
//! hash, so a worker running on the same machine as the web server does not take cores from the games people are playing.

use async_trait::async_trait;
use chess_core::score;
use coach::{EvalError, EvalSource, PlyEval};
use engine::{ChessEngine, EngineError, Lane, PositionSpec, SearchLimit, SearchRequest};
use std::sync::Arc;

pub struct EngineEvals {
    engine: Arc<dyn ChessEngine>,
    name: String,
}

impl EngineEvals {
    /// `name` is stored with every analysis, such as `stockfish`.
    pub fn new(engine: Arc<dyn ChessEngine>, name: impl Into<String>) -> EngineEvals {
        EngineEvals {
            engine,
            name: name.into(),
        }
    }
}

fn refuse(e: EngineError) -> EvalError {
    match e {
        EngineError::Busy { message, .. } => EvalError::Busy(message),
        EngineError::NotConfigured => EvalError::Unavailable(e.to_string()),
        EngineError::Unavailable(message) => EvalError::Unavailable(message),
        EngineError::Invalid(message) => EvalError::Invalid(message),
    }
}

#[async_trait]
impl EvalSource for EngineEvals {
    async fn evaluate(&self, fen: &str, depth: u32) -> Result<PlyEval, EvalError> {
        let request = SearchRequest::new(
            PositionSpec::fen(fen),
            20,
            1,
            SearchLimit::Depth(depth),
            Lane::Review,
        )
        .map_err(refuse)?;
        let result = self.engine.search(request).await.map_err(refuse)?;
        let line = result
            .lines
            .first()
            .ok_or_else(|| EvalError::Unavailable("the engine gave no line".into()))?;
        Ok(PlyEval {
            value: score::value(line.score),
            best: result.best_move_uci,
            depth: line.depth,
        })
    }

    fn name(&self) -> String {
        self.name.clone()
    }
}
