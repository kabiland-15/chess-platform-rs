//! Creating games, moving, setting up positions, asking the engine for a move, undoing, resigning and analysing.
//! Rules come from `chess-core`. The engine comes from the `engine` crate. Nothing here knows how either works.
//!
//! The order of checks matters: a request that needs a legal position answers 422 before it ever reaches the engine, so
//! an illegal sandbox position is reported as illegal whether or not Stockfish is running.

use std::sync::Arc;

use chess_core::{
    Color, EMPTY_FEN, GameResult, MoveOutcome, Position, Score, SetupSpec, Termination, score,
};
use engine::{
    ChessEngine, EngineLine, Lane, PositionSpec, SearchLimit, SearchRequest, SearchResult,
};
use uuid::Uuid;

use crate::auth::Caller;
use crate::config::EngineConfig;
use crate::domain::{
    Found, Game, GameCell, GameMode, GameRepository, GameSnapshot, MoveAssessment, Ply,
};
use crate::dto::{color_name, termination_name};
use crate::error::ApiError;
use crate::review::ReviewService;

/// Sandbox engine moves always play at full strength.
const FULL_STRENGTH: u8 = 20;

pub struct CreateGameCommand {
    pub mode: GameMode,
    pub human_color: Color,
    pub skill_level: Option<u8>,
    pub fen: Option<String>,
}

pub struct GameService {
    repository: Arc<GameRepository>,
    engine: Arc<dyn ChessEngine>,
    reviews: Arc<ReviewService>,
    settings: EngineConfig,
}

impl GameService {
    pub fn new(
        repository: Arc<GameRepository>,
        engine: Arc<dyn ChessEngine>,
        reviews: Arc<ReviewService>,
        settings: EngineConfig,
    ) -> GameService {
        GameService {
            repository,
            engine,
            reviews,
            settings,
        }
    }

    /// The game, if it exists and is open to the caller. A game that belongs to someone else is reported as not found,
    /// the same as one that does not exist, so the API does not reveal which game ids are real.
    async fn cell(&self, id: &str, caller: &Caller) -> Result<Arc<GameCell>, ApiError> {
        let found = find_open(&self.repository, id, caller).await?;
        if found.fresh {
            // Read back from the database, so nothing has looked at it since: bring its review up to date.
            self.reviews.schedule(&found.cell);
        }
        Ok(found.cell)
    }

    /// Starts the review of a changed game in the background, and answers with a fresh copy that already says the game
    /// is under review, so a client knows to look again. Called after the game's lock has been released.
    async fn reviewed(&self, cell: &Arc<GameCell>) -> GameSnapshot {
        self.reviews.schedule(cell);
        cell.snapshot().await
    }

    // ------------------------------------------------------------------ create and read

    pub async fn create(
        &self,
        caller: &Caller,
        command: CreateGameCommand,
    ) -> Result<GameSnapshot, ApiError> {
        let id = Uuid::new_v4().to_string();
        let fen = command.fen.as_deref().filter(|f| !f.trim().is_empty());

        if command.mode == GameMode::Sandbox {
            // A sandbox may hold an illegal position, so no legality check here.
            let position = Position::from_fen(fen.unwrap_or(EMPTY_FEN))?;
            let game = Game::new(
                id,
                GameMode::Sandbox,
                command.human_color,
                None,
                position.fen(),
            );
            let cell = self
                .repository
                .create(game, caller.subject().map(str::to_owned))
                .await?;
            return Ok(self.reviewed(&cell).await);
        }

        let start = match fen {
            Some(f) => Position::from_fen(f)?,
            None => Position::start(),
        };
        start.require_legal()?;
        let skill = command
            .skill_level
            .unwrap_or(self.settings.default_skill_level);
        let mut game = Game::new(
            id,
            GameMode::Play,
            command.human_color,
            Some(skill),
            start.fen(),
        );
        // A human who plays Black (or a supplied FEN with the engine to move) needs the engine to open.
        if start.result().is_none() && start.turn() != command.human_color {
            let reply = self
                .engine_reply(
                    &game.start_fen,
                    Vec::new(),
                    &start,
                    skill,
                    SearchLimit::MoveTimeMillis(self.settings.play_move_time_ms),
                )
                .await?;
            game.commit(vec![ply(&reply)], reply.after.fen(), None);
        }
        let cell = self
            .repository
            .create(game, caller.subject().map(str::to_owned))
            .await?;
        Ok(self.reviewed(&cell).await)
    }

    pub async fn get(&self, id: &str, caller: &Caller) -> Result<GameSnapshot, ApiError> {
        Ok(self.cell(id, caller).await?.snapshot().await)
    }

    /// A board of the caller's own that holds the moves of a finished two-player match, so they can look it over with
    /// the engine. It is a SANDBOX game, so nothing on it is answered by the engine unless asked, and the automatic
    /// review starts at once. `result` is how the match ended, so the board can say so.
    pub async fn create_analysis_board(
        &self,
        caller: &Caller,
        viewpoint: Color,
        start_fen: String,
        plies: Vec<Ply>,
        fen: String,
        result: Option<GameResult>,
    ) -> Result<GameSnapshot, ApiError> {
        let mut game = Game::new(
            Uuid::new_v4().to_string(),
            GameMode::Sandbox,
            viewpoint,
            None,
            start_fen,
        );
        game.commit(plies, fen, None);
        if let Some(result) = result {
            game.resign(result);
        }
        let cell = self
            .repository
            .create(game, caller.subject().map(str::to_owned))
            .await?;
        Ok(self.reviewed(&cell).await)
    }

    // ------------------------------------------------------------------ moves

    /// Plays a human move. In PLAY the engine's reply is played in the same call. Both moves are committed together or
    /// not at all: if Stockfish fails, the game is left exactly as it was.
    ///
    /// `skill_override` is a new skill level for this and later engine moves, or `None` to keep the current one.
    pub async fn play_move(
        &self,
        id: &str,
        caller: &Caller,
        uci: &str,
        skill_override: Option<u8>,
    ) -> Result<GameSnapshot, ApiError> {
        let cell = self.cell(id, caller).await?;
        {
            let mut game = cell.game.lock().await;
            let position = playable_position(&game)?;
            if game.mode == GameMode::Play && position.turn() != game.human_color {
                return Err(ApiError::conflict(format!(
                    "It is not your turn. You play {}.",
                    color_name(game.human_color)
                )));
            }
            let mine = position.play(uci)?;
            let mut mine_ply = ply(&mine);
            if game.mode == GameMode::Play {
                // Only a person's own moves in a game against the computer are timed (an analysis board has no thinking).
                mine_ply.think_ms = game
                    .turn_started
                    .map(|t| t.elapsed().as_millis().min(u128::from(u32::MAX)) as u32);
            }
            let mut played = vec![mine_ply];
            let mut after = mine.after.clone();
            let skill = if game.mode == GameMode::Play {
                skill_override
            } else {
                None
            };

            if game.mode == GameMode::Play && after.result().is_none() {
                let level = skill
                    .or(game.skill_level)
                    .unwrap_or(self.settings.default_skill_level);
                let mut ucis: Vec<String> = game.history.iter().map(|p| p.uci.clone()).collect();
                ucis.push(mine.uci.clone());
                let reply = self
                    .engine_reply(
                        &game.start_fen,
                        ucis,
                        &after,
                        level,
                        SearchLimit::MoveTimeMillis(self.settings.play_move_time_ms),
                    )
                    .await?;
                played.push(ply(&reply));
                after = reply.after.clone();
            }
            game.commit(played, after.fen(), skill);
            cell.save(&mut game).await?;
        }
        Ok(self.reviewed(&cell).await)
    }

    /// SANDBOX only. Stockfish plays its best move at full strength, searched to a fixed depth.
    pub async fn engine_move(&self, id: &str, caller: &Caller) -> Result<GameSnapshot, ApiError> {
        let cell = self.cell(id, caller).await?;
        {
            let mut game = cell.game.lock().await;
            if game.mode != GameMode::Sandbox {
                return Err(ApiError::conflict(
                    "engine-move is for SANDBOX games. In PLAY the engine already replies inside /moves.",
                ));
            }
            let position = playable_position(&game)?;
            let ucis: Vec<String> = game.history.iter().map(|p| p.uci.clone()).collect();
            let reply = self
                .engine_reply(
                    &game.start_fen,
                    ucis,
                    &position,
                    FULL_STRENGTH,
                    SearchLimit::Depth(self.settings.sandbox_depth),
                )
                .await?;
            game.commit(vec![ply(&reply)], reply.after.fen(), None);
            cell.save(&mut game).await?;
        }
        Ok(self.reviewed(&cell).await)
    }

    // ------------------------------------------------------------------ sandbox setup

    /// SANDBOX only. Writes a new position (legal or not) and clears the move list.
    pub async fn setup(
        &self,
        id: &str,
        caller: &Caller,
        spec: &SetupSpec,
    ) -> Result<GameSnapshot, ApiError> {
        let cell = self.cell(id, caller).await?;
        {
            let mut game = cell.game.lock().await;
            if game.mode != GameMode::Sandbox {
                return Err(ApiError::conflict(
                    "setup is for SANDBOX games. A PLAY game cannot be rearranged.",
                ));
            }
            let position = Position::from_setup(spec)?;
            game.reset(position.fen());
            cell.save(&mut game).await?;
        }
        Ok(self.reviewed(&cell).await)
    }

    // ------------------------------------------------------------------ undo and resign

    /// Takes back the last move. In PLAY that is the engine's reply and your move before it, so it is your turn again.
    /// In SANDBOX it is exactly one move.
    pub async fn undo(&self, id: &str, caller: &Caller) -> Result<GameSnapshot, ApiError> {
        let cell = self.cell(id, caller).await?;
        {
            let mut game = cell.game.lock().await;
            if game.resignation.is_some() {
                return Err(ApiError::conflict(
                    "The game is over by resignation. Start a new game.",
                ));
            }
            let mut remove = 0;
            if game.mode == GameMode::Sandbox {
                remove = usize::from(!game.history.is_empty());
            } else {
                // Walk back until it is the human's turn again.
                for i in (0..game.history.len()).rev() {
                    remove += 1;
                    if Position::from_fen(&game.history[i].fen_before)?.turn() == game.human_color {
                        break;
                    }
                    if i == 0 {
                        remove = 0; // would leave the engine to move with nothing played
                    }
                }
            }
            if remove == 0 {
                return Err(ApiError::conflict("There is no move to undo."));
            }
            game.undo(remove);
            cell.save(&mut game).await?;
        }
        Ok(self.reviewed(&cell).await)
    }

    /// PLAY only. The human gives up.
    pub async fn resign(&self, id: &str, caller: &Caller) -> Result<GameSnapshot, ApiError> {
        let cell = self.cell(id, caller).await?;
        {
            let mut game = cell.game.lock().await;
            if game.mode != GameMode::Play {
                return Err(ApiError::conflict("resign is for PLAY games."));
            }
            let position = Position::from_fen(&game.fen)?;
            if game.resignation.is_some() || position.result().is_some() {
                return Err(ApiError::conflict("The game is already over."));
            }
            let winner = game.human_color.opposite();
            game.resign(GameResult::win_for(winner, Termination::Resignation));
            cell.save(&mut game).await?;
        }
        Ok(cell.snapshot().await)
    }

    // ------------------------------------------------------------------ helpers

    async fn engine_reply(
        &self,
        start_fen: &str,
        uci_history: Vec<String>,
        current: &Position,
        skill: u8,
        limit: SearchLimit,
    ) -> Result<MoveOutcome, ApiError> {
        // The play lane: a player is waiting, so this never queues behind an analysis.
        let request = SearchRequest::new(
            PositionSpec::from(start_fen, uci_history),
            skill,
            1,
            limit,
            Lane::Play,
        )?;
        let result = self.engine.search(request).await?;
        let Some(best) = result.best_move_uci else {
            return Err(ApiError::EngineReply(format!(
                "Stockfish found no move in {}.",
                current.fen()
            )));
        };
        current.play(&best).map_err(|_| {
            ApiError::EngineReply(format!(
                "Stockfish answered {best}, which is not legal in {}.",
                current.fen()
            ))
        })
    }
}

async fn find_open(
    repository: &GameRepository,
    id: &str,
    caller: &Caller,
) -> Result<Found, ApiError> {
    repository
        .find(id)
        .await?
        .filter(|found| found.cell.is_open_to(caller.subject()))
        .ok_or_else(|| ApiError::not_found(id))
}

/// The game's position, checked to be legal (422) and not finished (409).
fn playable_position(game: &Game) -> Result<Position, ApiError> {
    if game.resignation.is_some() {
        return Err(ApiError::conflict("The game is over: you resigned."));
    }
    let position = Position::from_fen(&game.fen)?;
    position.require_legal()?;
    if let Some(result) = position.result() {
        return Err(ApiError::conflict(format!(
            "The game is over: {}.",
            termination_name(result.reason)
        )));
    }
    Ok(position)
}

fn ply(outcome: &MoveOutcome) -> Ply {
    Ply {
        uci: outcome.uci.clone(),
        san: outcome.san.clone(),
        fen_before: outcome.before.fen(),
        fen_after: outcome.after.fen(),
        classification: None,
        think_ms: None,
    }
}

// ---------------------------------------------------------------------- analysis

/// Runs Stockfish on a game's current position and grades the last human move.
/// Analysis never changes the position. It only attaches its findings to the game.
pub struct AnalysisService {
    repository: Arc<GameRepository>,
    engine: Arc<dyn ChessEngine>,
}

impl AnalysisService {
    pub fn new(repository: Arc<GameRepository>, engine: Arc<dyn ChessEngine>) -> AnalysisService {
        AnalysisService { repository, engine }
    }

    pub async fn analyse(
        &self,
        id: &str,
        caller: &Caller,
        depth: u32,
        multipv: u32,
    ) -> Result<GameSnapshot, ApiError> {
        let cell = find_open(&self.repository, id, caller).await?.cell;
        {
            let mut game = cell.game.lock().await;
            let position = Position::from_fen(&game.fen)?;
            position.require_legal()?;

            // 1. The current position: SAN lines and White's-point-of-view scores.
            let mut lines: Vec<EngineLine> = Vec::new();
            if position.result().is_none() {
                let result = self.engine.analyse(&position.fen(), depth, multipv).await?;
                lines = require_lines(result, &position.fen())?.lines;
            }

            // 2. The last human move, if there is one, graded against the engine's best move at the same depth.
            let index = graded_ply_index(&game);
            let assessment = match index {
                Some(i) => {
                    let ply = game.history[i].clone();
                    Some(self.assess(&ply, &position, &lines, depth).await?)
                }
                None => None,
            };
            game.record_analysis(lines, assessment, index);
            cell.save(&mut game).await?;
        }
        Ok(cell.snapshot().await)
    }

    async fn assess(
        &self,
        ply: &Ply,
        current: &Position,
        current_lines: &[EngineLine],
        depth: u32,
    ) -> Result<MoveAssessment, ApiError> {
        let before = Position::from_fen(&ply.fen_before)?;
        let after = Position::from_fen(&ply.fen_after)?;
        let mover = before.turn();

        let before_result = self.engine.analyse(&ply.fen_before, depth, 1).await?;
        let before_result = require_lines(before_result, &ply.fen_before)?;
        let best_before = &before_result.lines[0];
        let best_uci = before_result
            .best_move_uci
            .clone()
            .or_else(|| best_before.uci.first().cloned())
            .ok_or_else(|| {
                ApiError::EngineReply(format!(
                    "Stockfish returned no move for {}.",
                    ply.fen_before
                ))
            })?;
        let best_san = before.san(&best_uci)?;
        let before_for_mover = from_white(best_before.score, mover);

        let after_for_mover = if let Some(ended) = after.result() {
            // The game ended on this move. No search is needed and none is possible.
            if ended.reason == Termination::Checkmate {
                Score::mate_in(0)
            } else {
                Score::centipawns(0)
            }
        } else if &after == current && !current_lines.is_empty() {
            from_white(current_lines[0].score, mover)
        } else {
            let result = self.engine.analyse(&ply.fen_after, depth, 1).await?;
            from_white(require_lines(result, &ply.fen_after)?.lines[0].score, mover)
        };

        let played_best = ply.uci == best_uci;
        let label = score::classify(played_best, before_for_mover, after_for_mover);
        let loss = if played_best {
            0
        } else {
            score::centipawn_loss(before_for_mover, after_for_mover)
        };
        Ok(MoveAssessment {
            mover,
            move_uci: ply.uci.clone(),
            move_san: ply.san.clone(),
            before: before_for_mover,
            after: after_for_mover,
            centipawn_loss: loss,
            classification: label,
            best_move_uci: best_uci,
            best_move_san: best_san,
            depth,
        })
    }
}

/// In PLAY the last move made by the human. In SANDBOX the last move, whoever played it.
fn graded_ply_index(game: &Game) -> Option<usize> {
    (0..game.history.len()).rev().find(|&i| {
        game.mode == GameMode::Sandbox
            || Position::from_fen(&game.history[i].fen_before)
                .is_ok_and(|p| p.turn() == game.human_color)
    })
}

fn from_white(white: Score, perspective: Color) -> Score {
    if perspective == Color::White {
        white
    } else {
        white.negate()
    }
}

fn require_lines(result: SearchResult, fen: &str) -> Result<SearchResult, ApiError> {
    if result.lines.is_empty() {
        return Err(ApiError::EngineReply(format!(
            "Stockfish returned no analysis for {fen}."
        )));
    }
    Ok(result)
}
