//! Games, as the server keeps them in memory.
//!
//! A [`Game`] stores only the start FEN, the plies and the current FEN. The rules live in `chess-core`. Everything the
//! automatic review finds is stored by position (FEN), so a result stays correct whatever the game did since.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, RwLock};

use chess_core::{Color, GameResult, MoveClassification, Position, Score, Termination, score};
use chrono::NaiveDateTime;
use engine::EngineLine;

use crate::error::ApiError;
use crate::review::ReviewState;
use crate::store::convert::{self, color_name, parse_color};
use crate::store::{GameRecord, Store, StoreError, StoreStatus};

/// How many reviewed positions one game remembers. The oldest are forgotten first.
const MAX_REVIEWED_POSITIONS: usize = 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GameMode {
    /// Standard rules. Stockfish answers every human move.
    Play,
    /// An open board. Nothing moves unless asked to.
    Sandbox,
}

/// One half move. `classification` stays `None` until a move has been analysed by hand.
/// The positions before and after are kept so a move can be analysed or undone without replaying the game.
#[derive(Debug, Clone)]
pub struct Ply {
    pub uci: String,
    pub san: String,
    pub fen_before: String,
    pub fen_after: String,
    pub classification: Option<MoveClassification>,
    /// How long the person thought before it, if that was measured (see `MoveRec::think_ms`).
    pub think_ms: Option<u32>,
}

/// How good a played move was, from a manual analysis. Both scores are from the point of view of the side that moved.
#[derive(Debug, Clone)]
pub struct MoveAssessment {
    pub mover: Color,
    pub move_uci: String,
    pub move_san: String,
    pub before: Score,
    pub after: Score,
    pub centipawn_loss: i32,
    pub classification: MoveClassification,
    pub best_move_uci: String,
    pub best_move_san: String,
    pub depth: u32,
}

/// What the automatic review found for one position: the engine's best line and best move.
#[derive(Debug, Clone)]
pub struct PositionEval {
    /// The best line, scored from White's point of view. `None` when the engine returned nothing for it.
    pub line: Option<EngineLine>,
    /// The engine's first choice in UCI. `None` when the engine returned nothing for it.
    pub best_uci: Option<String>,
    pub depth: u32,
}

impl PositionEval {
    /// A result that says "searched, nothing usable", so the review does not search the same position again.
    pub fn empty(depth: u32) -> PositionEval {
        PositionEval {
            line: None,
            best_uci: None,
            depth,
        }
    }

    pub fn usable(&self) -> bool {
        self.line.is_some() && self.best_uci.is_some()
    }
}

#[derive(Debug)]
pub struct Game {
    pub id: String,
    pub mode: GameMode,
    pub human_color: Color,
    pub skill_level: Option<u8>,
    pub start_fen: String,
    pub fen: String,
    pub history: Vec<Ply>,
    pub lines: Vec<EngineLine>,
    pub last_evaluation: Option<MoveAssessment>,
    pub resignation: Option<GameResult>,
    /// The version of this game in the database, which a write must match. 0 until the game is first updated.
    pub version: u64,
    /// When the person's turn began, for timing their move. Not stored: a game read back from the database has none, and
    /// the first move after that goes unmeasured.
    pub turn_started: Option<std::time::Instant>,
    evals: HashMap<String, PositionEval>,
    eval_order: VecDeque<String>,
}

impl Game {
    pub fn new(
        id: String,
        mode: GameMode,
        human_color: Color,
        skill_level: Option<u8>,
        start_fen: String,
    ) -> Game {
        Game {
            id,
            mode,
            human_color,
            skill_level,
            fen: start_fen.clone(),
            start_fen,
            history: Vec::new(),
            lines: Vec::new(),
            last_evaluation: None,
            resignation: None,
            version: 0,
            turn_started: Some(std::time::Instant::now()),
            evals: HashMap::new(),
            eval_order: VecDeque::new(),
        }
    }

    /// The game as it is stored: the start position and the moves. Positions are replayed when it is loaded.
    pub fn to_record(
        &self,
        owner: &Option<String>,
        created_at: NaiveDateTime,
        updated_at: NaiveDateTime,
    ) -> GameRecord {
        GameRecord {
            id: self.id.clone(),
            owner: owner.clone(),
            mode: match self.mode {
                GameMode::Play => "PLAY",
                GameMode::Sandbox => "SANDBOX",
            }
            .to_string(),
            human_color: color_name(self.human_color).to_string(),
            skill_level: self.skill_level,
            start_fen: self.start_fen.clone(),
            fen: self.fen.clone(),
            moves: convert::moves_rec(&self.history),
            result: self.resignation.map(convert::result_rec),
            version: self.version,
            created_at,
            updated_at,
        }
    }

    /// Rebuilds a game from what was stored, by replaying its moves. A stored game that does not replay to the position
    /// it says it is in is refused.
    pub fn from_record(record: &GameRecord) -> Result<Game, StoreError> {
        let mode = match record.mode.as_str() {
            "PLAY" => GameMode::Play,
            "SANDBOX" => GameMode::Sandbox,
            other => return Err(StoreError::Corrupt(format!("'{other}' is not a game mode"))),
        };
        let (history, end) = convert::replay(&record.start_fen, &record.moves)?;
        if end.fen() != record.fen {
            return Err(StoreError::Corrupt(format!(
                "game {} replays to {} but is stored as {}",
                record.id,
                end.fen(),
                record.fen
            )));
        }
        let mut game = Game::new(
            record.id.clone(),
            mode,
            parse_color(&record.human_color)?,
            record.skill_level,
            record.start_fen.clone(),
        );
        game.fen = record.fen.clone();
        game.history = history;
        game.resignation = record
            .result
            .as_ref()
            .map(convert::parse_result)
            .transpose()?;
        game.version = record.version;
        game.turn_started = None;
        Ok(game)
    }

    /// Applies moves, moves the game to `new_fen`, and drops any analysis that described the old position.
    pub fn commit(&mut self, plies: Vec<Ply>, new_fen: String, new_skill: Option<u8>) {
        self.history.extend(plies);
        self.fen = new_fen;
        self.turn_started = Some(std::time::Instant::now());
        if new_skill.is_some() {
            self.skill_level = new_skill;
        }
        self.clear_analysis();
    }

    /// Sandbox setup: a new position, an empty move list.
    pub fn reset(&mut self, new_fen: String) {
        self.start_fen = new_fen.clone();
        self.fen = new_fen;
        self.history.clear();
        self.resignation = None;
        self.clear_analysis();
    }

    /// Removes the last `count` plies and returns to the position before them.
    pub fn undo(&mut self, count: usize) {
        for _ in 0..count {
            self.history.pop();
        }
        self.fen = self
            .history
            .last()
            .map_or_else(|| self.start_fen.clone(), |p| p.fen_after.clone());
        self.clear_analysis();
    }

    pub fn resign(&mut self, result: GameResult) {
        self.resignation = Some(result);
        self.clear_analysis();
    }

    /// Stores the outcome of an analysis run.
    pub fn record_analysis(
        &mut self,
        lines: Vec<EngineLine>,
        assessment: Option<MoveAssessment>,
        graded_index: Option<usize>,
    ) {
        self.lines = lines;
        if let (Some(index), Some(a)) = (graded_index, &assessment) {
            self.history[index].classification = Some(a.classification);
        }
        self.last_evaluation = assessment;
    }

    fn clear_analysis(&mut self) {
        self.lines.clear();
        self.last_evaluation = None;
    }

    /// Stores what the review found for one position.
    pub fn record_eval(&mut self, fen: String, eval: PositionEval) {
        if self.evals.insert(fen.clone(), eval).is_none() {
            self.eval_order.push_back(fen);
            while self.eval_order.len() > MAX_REVIEWED_POSITIONS {
                if let Some(oldest) = self.eval_order.pop_front() {
                    self.evals.remove(&oldest);
                }
            }
        }
    }

    pub fn snapshot(&self, review_running: bool, review_error: Option<String>) -> GameSnapshot {
        GameSnapshot {
            id: self.id.clone(),
            mode: self.mode,
            start_fen: self.start_fen.clone(),
            fen: self.fen.clone(),
            history: self.history.clone(),
            lines: self.lines.clone(),
            last_evaluation: self.last_evaluation.clone(),
            resignation: self.resignation,
            skill_level: self.skill_level,
            human_color: self.human_color,
            evals: self.evals.clone(),
            review_running,
            review_error,
        }
    }
}

/// An immutable copy of a game, safe to read from any thread.
#[derive(Debug, Clone)]
pub struct GameSnapshot {
    pub id: String,
    pub mode: GameMode,
    pub start_fen: String,
    pub fen: String,
    pub history: Vec<Ply>,
    pub lines: Vec<EngineLine>,
    pub last_evaluation: Option<MoveAssessment>,
    pub resignation: Option<GameResult>,
    pub skill_level: Option<u8>,
    pub human_color: Color,
    /// What the automatic review has found so far, by position (FEN).
    pub evals: HashMap<String, PositionEval>,
    /// True while the review is still searching positions of this game.
    pub review_running: bool,
    /// Why the review could not search, if it could not.
    pub review_error: Option<String>,
}

// ---------------------------------------------------------------------- where games live

/// A game and the review state that goes with it. The game is behind a lock; the review state has its own.
pub struct GameCell {
    /// Who created the game (the IAM service's id for them), or `None` when it was created with sign-in off.
    pub owner: Option<String>,
    pub created_at: NaiveDateTime,
    pub game: tokio::sync::Mutex<Game>,
    pub review: ReviewState,
    store: Arc<dyn Store>,
    status: Arc<StoreStatus>,
    last_used: AtomicI64,
    stale: AtomicBool,
}

fn now_utc() -> NaiveDateTime {
    chrono::Utc::now().naive_utc()
}

impl GameCell {
    /// May this person see and change the game? A game made with sign-in off belongs to nobody and is open to all. Any
    /// other game is open to its owner only.
    pub fn is_open_to(&self, subject: Option<&str>) -> bool {
        match &self.owner {
            None => true,
            Some(owner) => subject == Some(owner.as_str()),
        }
    }

    /// A copy of the game as it is now, with the review's state at the same moment.
    pub async fn snapshot(&self) -> GameSnapshot {
        let game = self.game.lock().await;
        game.snapshot(self.review.running(), self.review.error())
    }

    /// Writes the game to the database. Call it, with the game still locked, right after changing it.
    ///
    /// If the database cannot be reached the game carries on in memory and the failure is remembered (the health check
    /// shows it): every write is the whole game, so the next one that gets through brings the database up to date. If the
    /// game was changed from somewhere else in the meantime (another server instance), this copy is dropped, the caller
    /// is told to reload, and the next request reads the game afresh.
    pub async fn save(&self, game: &mut Game) -> Result<(), ApiError> {
        let record = game.to_record(&self.owner, self.created_at, now_utc());
        match self.store.update_game(&record).await {
            Ok(version) => {
                game.version = version;
                self.status.ok();
                Ok(())
            }
            Err(StoreError::Conflict) => {
                self.stale.store(true, Ordering::Relaxed);
                Err(StoreError::Conflict.into())
            }
            Err(e) => {
                tracing::error!(
                    "Could not save game {}: {e}. It continues in memory.",
                    game.id
                );
                self.status.failed(e.to_string());
                Ok(())
            }
        }
    }

    fn touch(&self) {
        self.last_used
            .store(now_utc().and_utc().timestamp(), Ordering::Relaxed);
    }

    fn idle_seconds(&self) -> i64 {
        now_utc().and_utc().timestamp() - self.last_used.load(Ordering::Relaxed)
    }
}

/// What a lookup found.
pub struct Found {
    pub cell: Arc<GameCell>,
    /// True when it was just read from the database, so nothing has looked at it since the server last held it.
    pub fresh: bool,
}

/// The games in use, in memory, in front of the database. A game that is not here is read from the database; a game that
/// has been idle for a while is dropped from here (it stays in the database).
pub struct GameRepository {
    games: RwLock<HashMap<String, Arc<GameCell>>>,
    store: Arc<dyn Store>,
    status: Arc<StoreStatus>,
}

impl GameRepository {
    pub fn new(store: Arc<dyn Store>, status: Arc<StoreStatus>) -> GameRepository {
        GameRepository {
            games: RwLock::new(HashMap::new()),
            store,
            status,
        }
    }

    fn cell_for(
        &self,
        game: Game,
        owner: Option<String>,
        created_at: NaiveDateTime,
    ) -> Arc<GameCell> {
        let cell = Arc::new(GameCell {
            owner,
            created_at,
            game: tokio::sync::Mutex::new(game),
            review: ReviewState::default(),
            store: self.store.clone(),
            status: self.status.clone(),
            last_used: AtomicI64::new(0),
            stale: AtomicBool::new(false),
        });
        cell.touch();
        cell
    }

    /// Stores a new game, then keeps it in memory. If the database cannot take it the game is not created: a game that
    /// would vanish with the next restart is worse than an error now.
    pub async fn create(
        &self,
        game: Game,
        owner: Option<String>,
    ) -> Result<Arc<GameCell>, ApiError> {
        let now = now_utc();
        let record = game.to_record(&owner, now, now);
        if let Err(e) = self.store.insert_game(&record).await {
            self.status.failed(e.to_string());
            return Err(e.into());
        }
        self.status.ok();
        let id = game.id.clone();
        let cell = self.cell_for(game, owner, now);
        self.games
            .write()
            .expect("games lock")
            .insert(id, cell.clone());
        Ok(cell)
    }

    pub async fn find(&self, id: &str) -> Result<Option<Found>, ApiError> {
        let cached = self.games.read().expect("games lock").get(id).cloned();
        logbook::branch!("games.held_in_memory", cached.is_some(), id = id);
        if let Some(cell) = cached {
            if !logbook::branch!(
                "games.memory_copy_is_stale",
                cell.stale.load(Ordering::Relaxed),
                id = id
            ) {
                cell.touch();
                return Ok(Some(Found { cell, fresh: false }));
            }
            self.games.write().expect("games lock").remove(id);
        }
        let record = match self.store.load_game(id).await {
            Ok(r) => {
                self.status.ok();
                r
            }
            Err(e) => {
                self.status.failed(e.to_string());
                return Err(e.into());
            }
        };
        let Some(record) = record else {
            return Ok(None);
        };
        let game = Game::from_record(&record)?;
        let loaded = self.cell_for(game, record.owner.clone(), record.created_at);
        // Two requests may have loaded the same game at once. The first one in wins and the other uses it.
        let mut games = self.games.write().expect("games lock");
        if let Some(existing) = games.get(id) {
            existing.touch();
            return Ok(Some(Found {
                cell: existing.clone(),
                fresh: false,
            }));
        }
        games.insert(id.to_string(), loaded.clone());
        Ok(Some(Found {
            cell: loaded,
            fresh: true,
        }))
    }

    /// Drops games nobody has used for `idle_seconds`. Never one that is in use, or still being reviewed. Returns how many.
    pub fn sweep(&self, idle_seconds: i64) -> usize {
        let mut games = self.games.write().expect("games lock");
        let before = games.len();
        games.retain(|_, cell| {
            Arc::strong_count(cell) > 1
                || cell.review.running()
                || cell.idle_seconds() < idle_seconds
        });
        before - games.len()
    }

    /// How many games are held in memory.
    pub fn cached(&self) -> usize {
        self.games.read().expect("games lock").len()
    }
}

// ---------------------------------------------------------------------- the automatic review, graded

/// How good one played move was, worked out from the review's evaluation of the position before and after it.
/// Same rules as the manual analysis: both scores are from the mover's point of view, the engine's first choice is
/// "Best", everything else is graded by the centipawns it gave away.
#[derive(Debug, Clone)]
pub struct PlyReview {
    pub classification: MoveClassification,
    pub centipawn_loss: i32,
    pub best_move_uci: String,
    pub best_move_san: String,
}

impl PlyReview {
    /// Returns `None` when the review cannot grade this move yet, because a position it needs has not been searched.
    /// `after` is not needed (may be `None`) when the move ended the game.
    pub fn grade(
        ply: &Ply,
        before: Option<&PositionEval>,
        after: Option<&PositionEval>,
    ) -> Option<PlyReview> {
        let before = before.filter(|b| b.usable())?;
        let from = Position::from_fen(&ply.fen_before).ok()?;
        let to = Position::from_fen(&ply.fen_after).ok()?;
        let mover = from.turn();

        let after_for_mover = if let Some(ended) = to.result() {
            if ended.reason == Termination::Checkmate {
                Score::mate_in(0)
            } else {
                Score::centipawns(0)
            }
        } else {
            let after = after.filter(|a| a.usable())?;
            for_mover(after.line.as_ref()?.score, mover)
        };

        let best_uci = before.best_uci.as_deref()?;
        let before_for_mover = for_mover(before.line.as_ref()?.score, mover);
        let played_best = ply.uci == best_uci;
        let label = score::classify(played_best, before_for_mover, after_for_mover);
        let loss = if played_best {
            0
        } else {
            score::centipawn_loss(before_for_mover, after_for_mover)
        };
        Some(PlyReview {
            classification: label,
            centipawn_loss: loss,
            best_move_uci: best_uci.to_string(),
            best_move_san: from.san(best_uci).ok()?,
        })
    }
}

fn for_mover(white: Score, mover: Color) -> Score {
    if mover == Color::White {
        white
    } else {
        white.negate()
    }
}

/// The automatic review of a game as it stands: one entry per position and one per move, filled in as far as the
/// engine has got. `None` means "not searched yet".
#[derive(Debug)]
pub struct GameReview {
    /// Index k is the position after k plies, so 0 is the start. One more entry than there are plies.
    pub positions: Vec<Option<PositionEval>>,
    /// Index i is the grade of the move that led from position i to position i + 1.
    pub plies: Vec<Option<PlyReview>>,
    /// How many positions are settled: searched, or over (nothing to search).
    pub analysed: usize,
    /// How many positions the game has. 0 when the start position is illegal and so is never searched.
    pub total: usize,
}

impl GameReview {
    pub fn of(game: &GameSnapshot) -> GameReview {
        let fens = position_fens(game);

        // A sandbox board can hold an illegal position. It is never searched, so there is nothing to show.
        let start_is_legal = Position::from_fen(&game.start_fen).is_ok_and(|p| p.is_legal());
        if !start_is_legal {
            return GameReview {
                positions: fens.iter().map(|_| None).collect(),
                plies: game.history.iter().map(|_| None).collect(),
                analysed: 0,
                total: 0,
            };
        }

        let mut positions = Vec::with_capacity(fens.len());
        let mut analysed = 0;
        for fen in &fens {
            let eval = game.evals.get(fen).cloned();
            if eval.is_some() || is_over(fen) {
                analysed += 1;
            }
            positions.push(eval);
        }
        let plies = game
            .history
            .iter()
            .enumerate()
            .map(|(i, ply)| PlyReview::grade(ply, positions[i].as_ref(), positions[i + 1].as_ref()))
            .collect();
        GameReview {
            positions,
            plies,
            analysed,
            total: fens.len(),
        }
    }
}

/// The FEN of every position of the game: the start, then the position after each ply.
pub fn position_fens(game: &GameSnapshot) -> Vec<String> {
    let mut fens = vec![game.start_fen.clone()];
    fens.extend(game.history.iter().map(|p| p.fen_after.clone()));
    fens
}

/// True when the position is checkmate, stalemate or another ending, so there is nothing to search.
pub fn is_over(fen: &str) -> bool {
    Position::from_fen(fen).is_ok_and(|p| p.result().is_some())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::MemoryStore;

    fn repository() -> (GameRepository, Arc<MemoryStore>) {
        let store = Arc::new(MemoryStore::new());
        let repository = GameRepository::new(store.clone(), Arc::new(StoreStatus::new("MEMORY")));
        (repository, store)
    }

    fn game(id: &str) -> Game {
        Game::new(
            id.into(),
            GameMode::Sandbox,
            Color::White,
            None,
            chess_core::START_FEN.into(),
        )
    }

    /// Plays e4 e5 on a stored game, the way the service does: change it, then save it with the lock held.
    async fn play_two_moves(cell: &GameCell) {
        let mut g = cell.game.lock().await;
        let start = Position::start();
        let e4 = start.play("e2e4").unwrap();
        let e5 = e4.after.play("e7e5").unwrap();
        let plies = vec![
            Ply {
                uci: e4.uci.clone(),
                san: e4.san.clone(),
                fen_before: e4.before.fen(),
                fen_after: e4.after.fen(),
                classification: None,
                think_ms: None,
            },
            Ply {
                uci: e5.uci.clone(),
                san: e5.san.clone(),
                fen_before: e5.before.fen(),
                fen_after: e5.after.fen(),
                classification: Some(MoveClassification::Good),
                think_ms: None,
            },
        ];
        g.commit(plies, e5.after.fen(), None);
        cell.save(&mut g).await.unwrap();
    }

    #[tokio::test]
    async fn a_game_with_no_owner_is_open_to_everyone() {
        let (repository, _) = repository();
        let open = repository.create(game("open"), None).await.unwrap();
        assert!(open.is_open_to(None));
        assert!(open.is_open_to(Some("alice")));
    }

    #[tokio::test]
    async fn a_game_with_an_owner_is_open_to_that_person_only() {
        let (repository, _) = repository();
        let private = repository
            .create(game("private"), Some("alice".into()))
            .await
            .unwrap();
        assert!(private.is_open_to(Some("alice")));
        assert!(!private.is_open_to(Some("bob")));
        assert!(!private.is_open_to(Some("Alice")));
        assert!(
            !private.is_open_to(None),
            "a request with no sign-in cannot open a private game"
        );
        assert!(repository.find("private").await.unwrap().is_some());
        assert!(repository.find("nobody-made-this").await.unwrap().is_none());
    }

    #[tokio::test]
    async fn a_game_dropped_from_memory_is_read_back_exactly() {
        let (repository, _) = repository();
        let cell = repository
            .create(game("g1"), Some("alice".into()))
            .await
            .unwrap();
        play_two_moves(&cell).await;
        let before = cell.snapshot().await;
        drop(cell);

        assert_eq!(
            repository.sweep(0),
            1,
            "nobody holds it, so it leaves memory"
        );
        assert_eq!(repository.cached(), 0);

        let found = repository.find("g1").await.unwrap().unwrap();
        assert!(found.fresh, "it came from the database");
        assert_eq!(found.cell.owner.as_deref(), Some("alice"));
        let after = found.cell.snapshot().await;
        assert_eq!(after.fen, before.fen);
        assert_eq!(after.history.len(), 2);
        assert_eq!(after.history[1].san, "e5");
        assert_eq!(after.history[1].fen_before, before.history[1].fen_before);
        assert_eq!(
            after.history[1].classification,
            Some(MoveClassification::Good)
        );
        // And the next lookup is from memory.
        assert!(!repository.find("g1").await.unwrap().unwrap().fresh);
    }

    #[tokio::test]
    async fn a_game_in_use_is_never_dropped() {
        let (repository, _) = repository();
        let held = repository.create(game("busy"), None).await.unwrap();
        assert_eq!(repository.sweep(0), 0, "somebody holds it");
        drop(held);
        assert_eq!(repository.sweep(3600), 0, "it was used a moment ago");
        assert_eq!(repository.sweep(0), 1);
    }

    #[tokio::test]
    async fn a_game_changed_elsewhere_is_refused_and_read_afresh() {
        let (repository, store) = repository();
        let cell = repository.create(game("shared"), None).await.unwrap();

        // Another server instance changes the game in the database.
        let mut record = store.load_game("shared").await.unwrap().unwrap();
        record.updated_at += chrono::Duration::seconds(1);
        store.update_game(&record).await.unwrap();

        let mut g = cell.game.lock().await;
        let refused = cell.save(&mut g).await;
        assert!(matches!(refused, Err(ApiError::Conflict(_))));
        drop(g);
        drop(cell);

        // The stale copy is not served again: the next lookup reads the game from the database.
        let found = repository.find("shared").await.unwrap().unwrap();
        assert!(found.fresh);
        assert_eq!(found.cell.game.lock().await.version, 1);
    }

    #[tokio::test]
    async fn a_stored_game_that_cannot_be_replayed_is_not_loaded() {
        let (repository, store) = repository();
        repository.create(game("bad"), None).await.unwrap();
        let mut record = store.load_game("bad").await.unwrap().unwrap();
        record.moves = vec![crate::store::MoveRec {
            uci: "e2e5".into(),
            san: "?".into(),
            class: None,
            think_ms: None,
        }];
        record.fen = "somewhere else".into();
        store.update_game(&record).await.unwrap();
        repository.sweep(0);
        let result = repository.find("bad").await;
        assert!(
            matches!(result, Err(ApiError::Storage(_))),
            "{result:?}",
            result = result.map(|_| ())
        );
    }
}
