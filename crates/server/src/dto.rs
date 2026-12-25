//! The JSON the API reads and writes. Field names, enum spellings and nulls match the Java version exactly, so the
//! existing web client (and any other client of `/api/v1`) works against either server.

use chess_core::{
    Castling, Color, GameResult, MoveClassification, Outcome, PiecePlacement, PieceType, Position,
    Score, SetupSpec, Termination,
};
use engine::{EngineLine, EngineStatus};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::domain::{
    GameMode, GameReview, GameSnapshot, MoveAssessment, PositionEval, position_fens,
};

// ---------------------------------------------------------------------- enums

/// The two sides.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ColorDto {
    White,
    Black,
}

impl From<Color> for ColorDto {
    fn from(c: Color) -> Self {
        match c {
            Color::White => ColorDto::White,
            Color::Black => ColorDto::Black,
        }
    }
}

impl From<ColorDto> for Color {
    fn from(c: ColorDto) -> Self {
        match c {
            ColorDto::White => Color::White,
            ColorDto::Black => Color::Black,
        }
    }
}

/// PLAY: standard rules against Stockfish. SANDBOX: an open board.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum GameModeDto {
    Play,
    Sandbox,
}

impl From<GameMode> for GameModeDto {
    fn from(m: GameMode) -> Self {
        match m {
            GameMode::Play => GameModeDto::Play,
            GameMode::Sandbox => GameModeDto::Sandbox,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, ToSchema)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum OutcomeDto {
    WhiteWin,
    BlackWin,
    Draw,
}

#[derive(Debug, Clone, Copy, Serialize, ToSchema)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum TerminationDto {
    Checkmate,
    Stalemate,
    InsufficientMaterial,
    SeventyFiveMoveRule,
    Resignation,
    Timeout,
    Agreement,
    Abandonment,
}

/// The name Java gave the termination, used in messages such as "The game is over: CHECKMATE."
pub fn termination_name(t: Termination) -> &'static str {
    match t {
        Termination::Checkmate => "CHECKMATE",
        Termination::Stalemate => "STALEMATE",
        Termination::InsufficientMaterial => "INSUFFICIENT_MATERIAL",
        Termination::SeventyFiveMoveRule => "SEVENTY_FIVE_MOVE_RULE",
        Termination::Resignation => "RESIGNATION",
        Termination::Timeout => "TIMEOUT",
        Termination::Agreement => "AGREEMENT",
        Termination::Abandonment => "ABANDONMENT",
    }
}

pub fn color_name(c: Color) -> &'static str {
    match c {
        Color::White => "WHITE",
        Color::Black => "BLACK",
    }
}

// ---------------------------------------------------------------------- requests

/// Checks a request after it has been read. Returns one reason per problem, written as `field: what is wrong`.
pub trait Validate {
    fn validate(&self) -> Vec<String>;
}

fn not_blank(field: &str, value: &Option<String>, out: &mut Vec<String>) {
    if value.as_deref().is_none_or(|v| v.trim().is_empty()) {
        out.push(format!("{field}: must not be blank"));
    }
}

fn in_range(field: &str, value: Option<i64>, min: i64, max: i64, out: &mut Vec<String>) {
    if let Some(v) = value {
        if v < min {
            out.push(format!("{field}: must be greater than or equal to {min}"));
        } else if v > max {
            out.push(format!("{field}: must be less than or equal to {max}"));
        }
    }
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CreateGameRequest {
    /// PLAY: standard rules against Stockfish. SANDBOX: an open board.
    pub mode: Option<GameModeDto>,
    /// The side you play. Default WHITE.
    pub human_color: Option<ColorDto>,
    /// Stockfish Skill Level for PLAY. 0 is weakest, 20 strongest. Default 10. Ignored in SANDBOX.
    #[schema(minimum = 0, maximum = 20)]
    pub skill_level: Option<i64>,
    /// Optional start position. PLAY: must be legal (422 otherwise). SANDBOX: stored even if illegal. Without it PLAY
    /// starts from the standard position and SANDBOX from an empty board.
    pub fen: Option<String>,
}

impl Validate for CreateGameRequest {
    fn validate(&self) -> Vec<String> {
        let mut out = Vec::new();
        if self.mode.is_none() {
            out.push("mode: must not be null".to_string());
        }
        in_range("skillLevel", self.skill_level, 0, 20, &mut out);
        out
    }
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MoveRequest {
    /// The move in UCI: e2e4, or e7e8q for a promotion.
    #[schema(example = "e2e4")]
    pub uci: Option<String>,
    /// PLAY only. Change the Stockfish skill level for this and later engine moves.
    #[schema(minimum = 0, maximum = 20)]
    pub skill_level: Option<i64>,
}

impl Validate for MoveRequest {
    fn validate(&self) -> Vec<String> {
        let mut out = Vec::new();
        not_blank("uci", &self.uci, &mut out);
        in_range("skillLevel", self.skill_level, 0, 20, &mut out);
        out
    }
}

/// A complete position. Whatever is not listed is empty. The position is stored even if it is illegal.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SetupRequest {
    pub pieces: Option<Vec<PieceDto>>,
    pub side_to_move: Option<ColorDto>,
    pub castling: Option<CastlingDto>,
    /// En-passant target square such as e3, or null for none.
    #[schema(example = "e3")]
    pub en_passant: Option<String>,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PieceDto {
    /// a1 to h8
    #[schema(example = "e2")]
    pub square: Option<String>,
    pub color: Option<ColorDto>,
    /// k, q, r, b, n or p
    #[serde(rename = "type")]
    #[schema(example = "p")]
    pub kind: Option<String>,
}

#[derive(Debug, Default, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields, default)]
pub struct CastlingDto {
    pub white_king_side: bool,
    pub white_queen_side: bool,
    pub black_king_side: bool,
    pub black_queen_side: bool,
}

impl Validate for SetupRequest {
    fn validate(&self) -> Vec<String> {
        let mut out = Vec::new();
        match &self.pieces {
            None => out.push("pieces: must not be null".to_string()),
            Some(pieces) => {
                for (i, p) in pieces.iter().enumerate() {
                    not_blank(&format!("pieces[{i}].square"), &p.square, &mut out);
                    if p.color.is_none() {
                        out.push(format!("pieces[{i}].color: must not be null"));
                    }
                    not_blank(&format!("pieces[{i}].type"), &p.kind, &mut out);
                }
            }
        }
        if self.side_to_move.is_none() {
            out.push("sideToMove: must not be null".to_string());
        }
        out
    }
}

impl SetupRequest {
    /// Turns a validated request into a setup. Fails when a piece type is not one of k, q, r, b, n, p.
    pub fn to_spec(&self) -> chess_core::Result<SetupSpec> {
        let mut pieces = Vec::new();
        for p in self.pieces.as_deref().unwrap_or_default() {
            pieces.push(PiecePlacement {
                square: p.square.clone().unwrap_or_default(),
                color: p.color.map_or(Color::White, Color::from),
                kind: PieceType::from_symbol(p.kind.as_deref().unwrap_or_default())?,
            });
        }
        let castling = self.castling.as_ref().map_or(Castling::NONE, |c| Castling {
            white_king_side: c.white_king_side,
            white_queen_side: c.white_queen_side,
            black_king_side: c.black_king_side,
            black_queen_side: c.black_queen_side,
        });
        Ok(SetupSpec {
            pieces,
            side_to_move: self.side_to_move.map_or(Color::White, Color::from),
            castling,
            en_passant: self.en_passant.clone(),
        })
    }
}

#[derive(Debug, Default, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AnalysisRequest {
    /// Search depth. Default 18, maximum 25.
    #[schema(default = 18, minimum = 1, maximum = 25)]
    pub depth: Option<i64>,
    /// Number of lines. Default 1, maximum 3.
    #[schema(default = 1, minimum = 1, maximum = 3)]
    pub multipv: Option<i64>,
}

impl AnalysisRequest {
    pub const DEFAULT_DEPTH: u32 = 18;
    pub const DEFAULT_MULTIPV: u32 = 1;

    pub fn depth_or_default(&self) -> u32 {
        self.depth.map_or(Self::DEFAULT_DEPTH, |d| d as u32)
    }

    pub fn multipv_or_default(&self) -> u32 {
        self.multipv.map_or(Self::DEFAULT_MULTIPV, |d| d as u32)
    }
}

impl Validate for AnalysisRequest {
    fn validate(&self) -> Vec<String> {
        let mut out = Vec::new();
        in_range("depth", self.depth, 1, 25, &mut out);
        in_range("multipv", self.multipv, 1, 3, &mut out);
        out
    }
}

// ---------------------------------------------------------------------- responses

/// An evaluation: centipawns, or a forced mate. Exactly one of `cp` and `mate` is set.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct ScoreView {
    /// Centipawns. Positive favours the side named by the perspective.
    pub cp: Option<i32>,
    /// Mate in N moves. Positive: the perspective side mates. Negative: it is mated. Zero: mate has just been delivered.
    pub mate: Option<i32>,
}

impl From<Score> for ScoreView {
    fn from(s: Score) -> Self {
        ScoreView {
            cp: s.cp(),
            mate: s.mate(),
        }
    }
}

/// One engine line. The evaluation is always from White's point of view.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct LineView {
    /// Rank of the line. 1 is the engine's best.
    pub multipv: u32,
    /// Search depth that produced the line.
    pub depth: u32,
    /// Centipawns from White's point of view. Null when the line is a mate.
    pub cp: Option<i32>,
    /// Mate in N from White's point of view. Positive: White mates. Negative: Black mates. Null when the score is centipawns.
    pub mate: Option<i32>,
    /// The moves in SAN.
    pub san: Vec<String>,
    /// The same moves in UCI.
    pub uci: Vec<String>,
    /// The SAN moves as numbered text, ready to show.
    #[schema(example = "12. Nf3 Nf6 13. d4")]
    pub text: String,
}

impl LineView {
    /// `from` is the position the line starts in.
    pub fn of(line: &EngineLine, from: &Position) -> LineView {
        LineView {
            multipv: line.multipv,
            depth: line.depth,
            cp: line.score.cp(),
            mate: line.score.mate(),
            san: line.san.clone(),
            uci: line.uci.clone(),
            text: numbered(from, &line.san),
        }
    }
}

/// Writes SAN moves with move numbers, starting from `from`: "12... Nf6 13. d4 d5".
fn numbered(from: &Position, san: &[String]) -> String {
    let mut out = String::new();
    let mut number = from.fullmove_number();
    let mut side = from.turn();
    for (i, mv) in san.iter().enumerate() {
        if side == Color::White {
            out.push_str(&format!("{number}. "));
        } else if i == 0 {
            out.push_str(&format!("{number}... "));
        }
        out.push_str(mv);
        if i + 1 < san.len() {
            out.push(' ');
        }
        if side == Color::Black {
            number += 1;
        }
        side = side.opposite();
    }
    out
}

/// One half move.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct HistoryEntry {
    pub uci: String,
    pub san: String,
    /// Best, Good, Inaccuracy, Mistake or Blunder once the move has been analysed, otherwise null. Filled in by the
    /// automatic review. A grade from a deeper /analysis replaces it.
    #[schema(example = "Best")]
    pub classification: Option<String>,
    /// The side that played the move.
    pub color: ColorDto,
    /// The move number this half move belongs to, as written in a score sheet.
    pub move_number: u32,
    /// The position after this move, so a client can show any point of the game.
    pub fen: String,
    /// Centipawns the move gave away compared with the engine's first choice. 0 for the best move. Null until the
    /// automatic review has graded it.
    pub centipawn_loss: Option<i32>,
    /// What the engine would have played instead, in SAN. Null until the automatic review has graded the move.
    pub best_move_san: Option<String>,
}

/// How good the last human move was. Both scores are from the point of view of the side that moved.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct MoveEvaluationView {
    /// The side that moved. `before` and `after` are from its point of view.
    pub perspective: ColorDto,
    pub move_uci: String,
    pub move_san: String,
    /// Engine evaluation before the move, assuming best play.
    pub before: ScoreView,
    /// Engine evaluation after the move.
    pub after: ScoreView,
    /// Centipawns given away compared with the engine's best move at the same depth. 0 for the best move.
    pub centipawn_loss: i32,
    #[schema(example = "Blunder")]
    pub classification: String,
    /// What the engine would have played.
    pub best_move_uci: String,
    pub best_move_san: String,
    pub depth: u32,
}

impl From<&MoveAssessment> for MoveEvaluationView {
    fn from(a: &MoveAssessment) -> Self {
        MoveEvaluationView {
            perspective: a.mover.into(),
            move_uci: a.move_uci.clone(),
            move_san: a.move_san.clone(),
            before: a.before.into(),
            after: a.after.into(),
            centipawn_loss: a.centipawn_loss,
            classification: a.classification.label().to_string(),
            best_move_uci: a.best_move_uci.clone(),
            best_move_san: a.best_move_san.clone(),
            depth: a.depth,
        }
    }
}

/// How the game ended.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct ResultView {
    pub outcome: OutcomeDto,
    /// PGN score: 1-0, 0-1 or 1/2-1/2.
    #[schema(example = "1-0")]
    pub score: String,
    pub reason: TerminationDto,
}

impl From<GameResult> for ResultView {
    fn from(r: GameResult) -> Self {
        ResultView {
            outcome: match r.outcome {
                Outcome::WhiteWin => OutcomeDto::WhiteWin,
                Outcome::BlackWin => OutcomeDto::BlackWin,
                Outcome::Draw => OutcomeDto::Draw,
            },
            score: r.outcome.score().to_string(),
            reason: match r.reason {
                Termination::Checkmate => TerminationDto::Checkmate,
                Termination::Stalemate => TerminationDto::Stalemate,
                Termination::InsufficientMaterial => TerminationDto::InsufficientMaterial,
                Termination::SeventyFiveMoveRule => TerminationDto::SeventyFiveMoveRule,
                Termination::Resignation => TerminationDto::Resignation,
                Termination::Timeout => TerminationDto::Timeout,
                Termination::Agreement => TerminationDto::Agreement,
                Termination::Abandonment => TerminationDto::Abandonment,
            },
        }
    }
}

/// What the automatic review found for one position. The line is scored from White's point of view.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PositionEvalView {
    /// The engine's first choice here, in UCI.
    pub best_move_uci: String,
    /// The same move in SAN.
    pub best_move_san: String,
    /// The best line from this position. Its score is the evaluation of the position.
    pub line: LineView,
}

/// The automatic analysis of every move. It runs in the background after each move, one line at a fixed depth. Poll
/// GET /games/{id} while `running` is true.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct ReviewView {
    /// True while positions are still being searched.
    pub running: bool,
    /// Why the review could not run, for example that Stockfish is down. Null when all is well.
    pub error: Option<String>,
    /// Search depth of the results so far. 0 before the first position is done.
    pub depth: u32,
    /// Positions finished so far.
    pub analysed: usize,
    /// Positions the game has: one more than the number of moves. 0 when the position is illegal, so nothing is searched.
    pub total: usize,
    /// One entry per position. Index k is the position after k moves, so 0 is the start. An entry is null until that
    /// position has been searched, or when the game is over there.
    pub positions: Vec<Option<PositionEvalView>>,
}

/// A game. Every endpoint that returns a game returns exactly this.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct GameView {
    pub id: String,
    pub mode: GameModeDto,
    /// The current position. Stored as given even when it is illegal.
    pub fen: String,
    /// The side to move.
    pub turn: ColorDto,
    /// Legal moves for the side to move, in UCI. Empty when the game is over or the position is illegal.
    pub legal_moves: Vec<String>,
    /// Moves played since the game began, or since the last setup.
    pub history: Vec<HistoryEntry>,
    /// Grade of the last human move. Present only after /analysis, until the position changes.
    pub last_evaluation: Option<MoveEvaluationView>,
    /// Engine lines for the current position. Present only after /analysis, until the position changes.
    pub lines: Vec<LineView>,
    /// Set when the game is over, otherwise null.
    pub result: Option<ResultView>,
    /// Why the position is illegal. Empty when it is legal.
    pub reasons: Vec<String>,
    /// Stockfish skill level 0-20 for PLAY, null for SANDBOX.
    pub skill_level: Option<u8>,
    /// The side the human plays.
    pub human_color: ColorDto,
    /// True when the side to move is in check.
    pub check: bool,
    /// Square of the king in check, or null.
    #[schema(example = "e8")]
    pub check_square: Option<String>,
    /// The position the move list starts from. With history[i].fen it lets a client show any point of the game.
    pub start_fen: String,
    /// The automatic analysis of every move: a grade for each move and an evaluation of each position.
    pub review: ReviewView,
}

impl GameView {
    pub fn of(game: &GameSnapshot) -> GameView {
        let position = Position::from_fen(&game.fen).expect("a stored position is valid FEN");
        let reasons = position.legality_problems().to_vec();
        let legal = reasons.is_empty();

        let mut result = game.resignation;
        if result.is_none() && legal {
            result = position.result();
        }
        let review = GameReview::of(game);

        let history = game
            .history
            .iter()
            .zip(&review.plies)
            .map(|(p, graded)| {
                let before =
                    Position::from_fen(&p.fen_before).expect("a stored position is valid FEN");
                // A grade from a deeper manual /analysis is kept in preference to the review's.
                let label: Option<MoveClassification> = p
                    .classification
                    .or(graded.as_ref().map(|g| g.classification));
                HistoryEntry {
                    uci: p.uci.clone(),
                    san: p.san.clone(),
                    classification: label.map(|l| l.label().to_string()),
                    color: before.turn().into(),
                    move_number: before.fullmove_number(),
                    fen: p.fen_after.clone(),
                    centipawn_loss: graded.as_ref().map(|g| g.centipawn_loss),
                    best_move_san: graded.as_ref().map(|g| g.best_move_san.clone()),
                }
            })
            .collect();

        GameView {
            id: game.id.clone(),
            mode: game.mode.into(),
            fen: game.fen.clone(),
            turn: position.turn().into(),
            legal_moves: if legal {
                position
                    .legal_moves()
                    .map(<[String]>::to_vec)
                    .unwrap_or_default()
            } else {
                Vec::new()
            },
            history,
            last_evaluation: game.last_evaluation.as_ref().map(MoveEvaluationView::from),
            lines: game
                .lines
                .iter()
                .map(|l| LineView::of(l, &position))
                .collect(),
            result: result.map(ResultView::from),
            reasons,
            skill_level: game.skill_level,
            human_color: game.human_color.into(),
            check: legal && position.is_check().unwrap_or(false),
            check_square: if legal {
                position.check_square().ok().flatten()
            } else {
                None
            },
            start_fen: game.start_fen.clone(),
            review: review_view(game, &review),
        }
    }
}

fn review_view(game: &GameSnapshot, review: &GameReview) -> ReviewView {
    let fens = position_fens(game);
    let mut depth = 0;
    let positions = fens
        .iter()
        .zip(&review.positions)
        .map(|(fen, eval): (&String, &Option<PositionEval>)| {
            let eval = eval.as_ref().filter(|e| e.usable())?;
            let line = eval.line.as_ref()?;
            depth = depth.max(eval.depth);
            let from = Position::from_fen(fen).ok()?;
            Some(PositionEvalView {
                best_move_uci: eval.best_uci.clone()?,
                best_move_san: line.san.first().cloned().unwrap_or_default(),
                line: LineView::of(line, &from),
            })
        })
        .collect();
    ReviewView {
        running: game.review_running,
        error: game.review_error.clone(),
        depth,
        analysed: review.analysed,
        total: review.total,
        positions,
    }
}

/// The one body every error uses.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ErrorBody {
    /// HTTP status code.
    pub status: u16,
    pub message: String,
    /// Details. For a 422 these are the reasons the position is illegal.
    pub reasons: Vec<String>,
    /// Only on a rejected move: every legal move in UCI.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub legal_moves: Option<Vec<String>>,
}

/// Service health. The API is up whenever it answers. The engine is reported separately.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct HealthView {
    /// UP when the engine answered isready and the database answers, otherwise DEGRADED.
    #[schema(example = "UP")]
    pub status: String,
    pub engine: EngineHealth,
    pub database: DatabaseHealth,
}

/// Where games, matches and puzzles are kept, and whether it answers.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct DatabaseHealth {
    /// UP: it answered just now. DOWN: it did not.
    #[schema(example = "UP")]
    pub status: String,
    /// MYSQL, or MEMORY when no database is configured (everything is lost when the server stops).
    #[schema(example = "MYSQL")]
    pub kind: String,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct EngineHealth {
    /// UP: the process answered isready. BUSY: it is searching. DOWN: not configured, not startable or not answering.
    #[schema(example = "UP")]
    pub status: String,
    #[schema(example = "Stockfish 17")]
    pub name: Option<String>,
    pub message: String,
}

impl HealthView {
    pub fn of(status: &EngineStatus, database: DatabaseHealth) -> Self {
        let (state, name) = match status {
            EngineStatus::Up { name } => ("UP", Some(name.clone())),
            EngineStatus::Busy { .. } => ("BUSY", None),
            EngineStatus::Down { .. } => ("DOWN", None),
        };
        HealthView {
            status: if status.is_down() || database.status != "UP" {
                "DEGRADED"
            } else {
                "UP"
            }
            .to_string(),
            database,
            engine: EngineHealth {
                status: state.to_string(),
                name,
                message: status.message(),
            },
        }
    }
}

/// Who is signed in, and how people sign in here.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct MeView {
    /// OFF: nobody signs in and every game is open. DEV: fake sign-in for local testing. IAM: the real sign-in.
    #[schema(example = "OFF")]
    pub authentication: String,
    /// True when the token sent with this request was accepted.
    pub signed_in: bool,
    /// The person's id in the sign-in service. Null when not signed in.
    pub subject: Option<String>,
    /// What to call them. Null when not signed in or the token has no name.
    pub name: Option<String>,
    /// Where to send a person who is not signed in. Null when sign-in is off or no page was configured.
    pub sign_in_url: Option<String>,
    /// With IAM sign-in only (left out otherwise): what the web board needs to sign people in with the IAM service
    /// (Authorization Code + PKCE). Public information only, never a secret.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub iam: Option<crate::auth::IamBrowser>,
}
