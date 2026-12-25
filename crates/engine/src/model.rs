use std::time::Duration;

use chess_core::{Position, START_FEN, Score};

use crate::error::EngineError;

/// Which Stockfish process a search runs on. Each lane has its own process and its own queue, so a long search in one
/// lane never delays a search in another.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Lane {
    /// Short, interactive searches that a player is waiting on: Stockfish's replies in PLAY and "engine move" in SANDBOX.
    Play,
    /// Deep searches the user asks for: the analysis of a position and the grading of a move.
    Analysis,
    /// The automatic review of every move: many short, shallow searches that nobody is waiting on.
    Review,
}

/// How long the engine may think: to a fixed depth or for a fixed time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchLimit {
    Depth(u32),
    MoveTimeMillis(u64),
}

impl SearchLimit {
    /// The UCI `go` command.
    pub fn command(self) -> String {
        match self {
            SearchLimit::Depth(d) => format!("go depth {d}"),
            SearchLimit::MoveTimeMillis(ms) => format!("go movetime {ms}"),
        }
    }

    fn validate(self) -> Result<(), EngineError> {
        match self {
            SearchLimit::Depth(0) => Err(EngineError::Invalid("Depth must be at least 1.".into())),
            SearchLimit::MoveTimeMillis(0) => Err(EngineError::Invalid(
                "Move time must be at least 1 ms.".into(),
            )),
            _ => Ok(()),
        }
    }
}

/// The position handed to the engine: either a FEN, or a start position plus moves.
/// The standard start is sent as `position startpos moves ...`, anything else as `position fen ... moves ...`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PositionSpec {
    pub start_fen: String,
    pub moves: Vec<String>,
}

impl PositionSpec {
    /// Exactly this position, with no history.
    pub fn fen(fen: impl Into<String>) -> PositionSpec {
        PositionSpec {
            start_fen: fen.into(),
            moves: Vec::new(),
        }
    }

    /// A start position and the moves played from it.
    pub fn from(start_fen: impl Into<String>, moves: Vec<String>) -> PositionSpec {
        PositionSpec {
            start_fen: start_fen.into(),
            moves,
        }
    }

    /// The UCI command that sets this position.
    pub fn command(&self) -> Result<String, EngineError> {
        let start =
            Position::from_fen(&self.start_fen).map_err(|e| EngineError::Invalid(e.to_string()))?;
        let mut command = String::from("position ");
        if start.fen() == START_FEN {
            command.push_str("startpos");
        } else {
            command.push_str("fen ");
            command.push_str(&self.start_fen);
        }
        if !self.moves.is_empty() {
            command.push_str(" moves ");
            command.push_str(&self.moves.join(" "));
        }
        Ok(command)
    }

    /// The position after all the moves, computed by chess-core.
    pub fn resulting(&self) -> Result<Position, EngineError> {
        Position::from_fen(&self.start_fen)
            .and_then(|p| p.play_all(&self.moves))
            .map_err(|e| EngineError::Invalid(e.to_string()))
    }
}

/// One search.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchRequest {
    pub position: PositionSpec,
    /// Stockfish's Skill Level option, 0 (weakest) to 20 (strongest).
    pub skill_level: u8,
    /// How many principal variations to report, at least 1.
    pub multi_pv: u32,
    pub limit: SearchLimit,
    /// Which engine process runs it.
    pub lane: Lane,
}

impl SearchRequest {
    pub fn new(
        position: PositionSpec,
        skill_level: u8,
        multi_pv: u32,
        limit: SearchLimit,
        lane: Lane,
    ) -> Result<SearchRequest, EngineError> {
        if skill_level > 20 {
            return Err(EngineError::Invalid("Skill level must be 0 to 20.".into()));
        }
        if multi_pv < 1 {
            return Err(EngineError::Invalid("MultiPV must be at least 1.".into()));
        }
        limit.validate()?;
        Ok(SearchRequest {
            position,
            skill_level,
            multi_pv,
            limit,
            lane,
        })
    }

    /// Full-strength analysis of a position, on the analysis lane.
    pub fn analysis(
        fen: impl Into<String>,
        depth: u32,
        multi_pv: u32,
    ) -> Result<SearchRequest, EngineError> {
        SearchRequest::new(
            PositionSpec::fen(fen),
            20,
            multi_pv,
            SearchLimit::Depth(depth),
            Lane::Analysis,
        )
    }
}

/// One principal variation. The score is from White's point of view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EngineLine {
    /// Rank of the line, 1 is the best.
    pub multipv: u32,
    /// Depth that produced it.
    pub depth: u32,
    /// For mate, positive means White mates and negative means Black mates.
    pub score: Score,
    /// The moves, converted from the engine's pv.
    pub uci: Vec<String>,
    /// The same moves in SAN, written by chess-core. Same length as `uci`.
    pub san: Vec<String>,
}

/// What a search returned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchResult {
    /// The principal variations, best first. May be empty for a very short move-time search.
    pub lines: Vec<EngineLine>,
    /// The engine's chosen move, or `None` when the position has no legal move.
    pub best_move_uci: Option<String>,
}

/// How to run one Stockfish process.
#[derive(Debug, Clone)]
pub struct EngineSettings {
    /// A short label for log lines, such as "play" or "analysis".
    pub name: String,
    /// The Stockfish binary, normally taken from the `STOCKFISH_PATH` environment variable.
    pub path: Option<String>,
    /// How long `uci` and `isready` may take.
    pub handshake_timeout: Duration,
    /// The longest a depth-limited search may run before it is stopped and its partial result used.
    pub search_timeout: Duration,
    /// How long the engine gets to answer after a `stop`.
    pub stop_grace: Duration,
    /// How long a status check waits for the queue before reporting the engine as busy.
    pub status_timeout: Duration,
    /// How long a search may wait for its turn before it is rejected as busy. `None` means as long as it takes.
    pub max_queue_wait: Option<Duration>,
    /// Stockfish's `Threads` option. Zero leaves Stockfish's default (1).
    pub threads: u32,
    /// Stockfish's `Hash` option in megabytes. Zero leaves Stockfish's default (16).
    pub hash_mb: u32,
}

impl EngineSettings {
    pub fn new(path: Option<String>) -> EngineSettings {
        EngineSettings {
            name: "engine".into(),
            path,
            handshake_timeout: Duration::from_secs(10),
            search_timeout: Duration::from_secs(120),
            stop_grace: Duration::from_secs(5),
            status_timeout: Duration::from_secs(3),
            max_queue_wait: None,
            threads: 0,
            hash_mb: 0,
        }
    }

    /// Settings with the path read from the `STOCKFISH_PATH` environment variable.
    pub fn from_environment() -> EngineSettings {
        EngineSettings::new(std::env::var("STOCKFISH_PATH").ok())
    }

    pub fn named(mut self, name: &str) -> Self {
        self.name = name.to_string();
        self
    }

    pub fn with_search_timeout(mut self, timeout: Duration) -> Self {
        self.search_timeout = timeout;
        self
    }

    pub fn with_max_queue_wait(mut self, wait: Duration) -> Self {
        self.max_queue_wait = (!wait.is_zero()).then_some(wait);
        self
    }

    pub fn with_resources(mut self, threads: u32, hash_mb: u32) -> Self {
        self.threads = threads;
        self.hash_mb = hash_mb;
        self
    }

    pub fn is_configured(&self) -> bool {
        self.path.as_deref().is_some_and(|p| !p.trim().is_empty())
    }
}
