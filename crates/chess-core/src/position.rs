use std::fmt;
use std::sync::OnceLock;

use shakmaty::fen::Fen;
use shakmaty::san::{San, SanPlus};
use shakmaty::{
    Board, CastlingMode, Chess, EnPassantMode, Piece, Position as RulesPosition, Role, Square,
};

use crate::error::{ChessError, Result};
use crate::types::{
    Color, GameResult, PiecePlacement, PieceType, SetupSpec, Termination, is_valid_square,
    square_index, square_name,
};

pub const START_FEN: &str = "rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1";
pub const EMPTY_FEN: &str = "8/8/8/8/8/8/8/8 w - - 0 1";

/// The seventy-five-move rule counts half moves.
const SEVENTY_FIVE_MOVES_AS_PLIES: u32 = 150;

/// The result of playing one legal move: the move in UCI and SAN, and the positions before and after it.
#[derive(Debug, Clone)]
pub struct MoveOutcome {
    pub uci: String,
    pub san: String,
    pub before: Position,
    pub after: Position,
}

/// An immutable chess position: board, side to move, castling rights, en-passant square and the two move counters.
///
/// A `Position` can hold an illegal arrangement (a sandbox setup may). Anything that needs the rules, such as listing
/// moves or playing one, first demands a legal position and returns [`ChessError::IllegalPosition`] with the reasons
/// otherwise. Move generation, castling, en passant, promotion, check detection and SAN all come from `shakmaty`.
/// This type only parses and prints FEN, and checks the structural conditions that define a legal position.
pub struct Position {
    /// Index 0 is a1, 7 is h1, 63 is h8.
    squares: [Option<Piece>; 64],
    turn: Color,
    /// Rights in `KQkq` order. Empty when there are none.
    castling: String,
    en_passant: Option<String>,
    halfmove_clock: u32,
    fullmove_number: u32,

    problems: OnceLock<Vec<String>>,
    rules: OnceLock<std::result::Result<Chess, String>>,
    legal: OnceLock<Vec<String>>,
}

impl Clone for Position {
    /// The copy starts without the cached rules and move list. They are cheap to rebuild.
    fn clone(&self) -> Self {
        Position::new(
            self.squares,
            self.turn,
            self.castling.clone(),
            self.en_passant.clone(),
            self.halfmove_clock,
            self.fullmove_number,
        )
    }
}

impl PartialEq for Position {
    fn eq(&self, other: &Self) -> bool {
        self.fen() == other.fen()
    }
}

impl Eq for Position {}

impl fmt::Display for Position {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.fen())
    }
}

impl fmt::Debug for Position {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Position").field(&self.fen()).finish()
    }
}

impl Position {
    fn new(
        squares: [Option<Piece>; 64],
        turn: Color,
        castling: String,
        en_passant: Option<String>,
        halfmove_clock: u32,
        fullmove_number: u32,
    ) -> Position {
        Position {
            squares,
            turn,
            castling,
            en_passant,
            halfmove_clock,
            fullmove_number,
            problems: OnceLock::new(),
            rules: OnceLock::new(),
            legal: OnceLock::new(),
        }
    }

    // ------------------------------------------------------------------ construction

    pub fn start() -> Position {
        Position::from_fen(START_FEN).expect("the start FEN is valid")
    }

    /// Parses FEN. The text must be well formed, but the position it describes may be illegal.
    /// Four to six fields are accepted; missing counters default to 0 and 1.
    pub fn from_fen(fen: &str) -> Result<Position> {
        let invalid = |m: String| ChessError::InvalidFen(m);
        let trimmed = fen.trim();
        if trimmed.is_empty() {
            return Err(invalid("The FEN is empty.".into()));
        }
        let f: Vec<&str> = trimmed.split_whitespace().collect();
        if f.len() < 4 || f.len() > 6 {
            return Err(invalid(format!(
                "A FEN needs 4 to 6 space separated fields but this one has {}.",
                f.len()
            )));
        }
        let rows: Vec<&str> = f[0].split('/').collect();
        if rows.len() != 8 {
            return Err(invalid(format!(
                "The piece placement must have 8 ranks separated by '/', found {}.",
                rows.len()
            )));
        }
        let mut squares: [Option<Piece>; 64] = [None; 64];
        for (row, text) in rows.iter().enumerate() {
            let rank = 7 - row;
            let mut file = 0usize;
            for c in text.chars() {
                if ('1'..='8').contains(&c) {
                    file += c as usize - '0' as usize;
                } else if let Some(piece) = Piece::from_char(c) {
                    if file > 7 {
                        return Err(invalid(format!(
                            "Rank {} has more than 8 squares.",
                            rank + 1
                        )));
                    }
                    squares[rank * 8 + file] = Some(piece);
                    file += 1;
                } else {
                    return Err(invalid(format!(
                        "Unknown character '{c}' in the piece placement."
                    )));
                }
                if file > 8 {
                    return Err(invalid(format!(
                        "Rank {} has more than 8 squares.",
                        rank + 1
                    )));
                }
            }
            if file != 8 {
                return Err(invalid(format!(
                    "Rank {} describes {} squares instead of 8.",
                    rank + 1,
                    file
                )));
            }
        }
        let turn = match f[1] {
            "w" => Color::White,
            "b" => Color::Black,
            other => {
                return Err(invalid(format!(
                    "The side to move must be w or b, not '{other}'."
                )));
            }
        };
        let castling = canonical_castling(f[2])?;
        let en_passant = if f[3] == "-" {
            None
        } else {
            Some(f[3].to_string())
        };
        if let Some(ep) = &en_passant
            && !is_valid_square(ep)
        {
            return Err(invalid(format!("'{ep}' is not a valid en-passant square.")));
        }
        let half = if f.len() > 4 {
            parse_counter(f[4], "halfmove clock", 0)?
        } else {
            0
        };
        let full = if f.len() > 5 {
            parse_counter(f[5], "fullmove number", 1)?
        } else {
            1
        };
        Ok(Position::new(
            squares, turn, castling, en_passant, half, full,
        ))
    }

    /// Builds a position from a free-form setup. Squares must be real and unique, but the position may be illegal.
    pub fn from_setup(setup: &SetupSpec) -> Result<Position> {
        let mut squares: [Option<Piece>; 64] = [None; 64];
        for p in &setup.pieces {
            let index = square_index(&p.square)?;
            if squares[index].is_some() {
                return Err(ChessError::InvalidSetup(format!(
                    "Square {} holds more than one piece.",
                    p.square
                )));
            }
            squares[index] = Some(Piece {
                color: p.color.to_shakmaty(),
                role: p.kind.to_shakmaty(),
            });
        }
        let ep = match setup.en_passant.as_deref() {
            None => None,
            Some(s) if s.trim().is_empty() || s == "-" => None,
            Some(s) => Some(s.to_string()),
        };
        if let Some(ep) = &ep
            && !is_valid_square(ep)
        {
            return Err(ChessError::InvalidSetup(format!(
                "'{ep}' is not a square. Use a1 to h8."
            )));
        }
        Ok(Position::new(
            squares,
            setup.side_to_move,
            setup.castling.letters(),
            ep,
            0,
            1,
        ))
    }

    // ------------------------------------------------------------------ plain accessors

    /// The position as FEN.
    pub fn fen(&self) -> String {
        let mut s = String::with_capacity(80);
        for rank in (0..8).rev() {
            let mut empty = 0;
            for file in 0..8 {
                match self.squares[rank * 8 + file] {
                    None => empty += 1,
                    Some(piece) => {
                        if empty > 0 {
                            s.push_str(&empty.to_string());
                            empty = 0;
                        }
                        s.push(piece.char());
                    }
                }
            }
            if empty > 0 {
                s.push_str(&empty.to_string());
            }
            if rank > 0 {
                s.push('/');
            }
        }
        s.push(' ');
        s.push(self.turn.fen_char());
        s.push(' ');
        s.push_str(if self.castling.is_empty() {
            "-"
        } else {
            &self.castling
        });
        s.push(' ');
        s.push_str(self.en_passant.as_deref().unwrap_or("-"));
        s.push_str(&format!(
            " {} {}",
            self.halfmove_clock, self.fullmove_number
        ));
        s
    }

    pub fn turn(&self) -> Color {
        self.turn
    }

    pub fn halfmove_clock(&self) -> u32 {
        self.halfmove_clock
    }

    pub fn fullmove_number(&self) -> u32 {
        self.fullmove_number
    }

    /// The en-passant target square, if any.
    pub fn en_passant_square(&self) -> Option<&str> {
        self.en_passant.as_deref()
    }

    /// Castling rights as FEN letters, empty when none.
    pub fn castling_rights(&self) -> &str {
        &self.castling
    }

    /// The pieces as something to ask about attacks and exchanges. Works on any position, legal or not.
    pub fn board(&self) -> crate::Board {
        crate::Board::from_squares(&self.squares)
    }

    /// Every piece on the board, a1 first.
    pub fn pieces(&self) -> Vec<PiecePlacement> {
        self.squares
            .iter()
            .enumerate()
            .filter_map(|(i, piece)| {
                piece.map(|p| PiecePlacement {
                    square: square_name(i),
                    color: if p.color == shakmaty::Color::White {
                        Color::White
                    } else {
                        Color::Black
                    },
                    kind: PieceType::from_shakmaty(p.role),
                })
            })
            .collect()
    }

    // ------------------------------------------------------------------ legality of the position

    /// Why this position is not legal. Empty when it is.
    ///
    /// A legal position has exactly one king per side, no pawns on rank 1 or 8, castling rights that match the king
    /// and rook squares, an en-passant square that is a real target, and the side that is not to move is not in
    /// check.
    pub fn legality_problems(&self) -> &[String] {
        self.problems.get_or_init(|| self.compute_problems())
    }

    pub fn is_legal(&self) -> bool {
        self.legality_problems().is_empty()
    }

    /// Returns this position or an error listing every reason it is not legal.
    pub fn require_legal(&self) -> Result<&Position> {
        let reasons = self.legality_problems();
        if reasons.is_empty() {
            Ok(self)
        } else {
            Err(ChessError::IllegalPosition {
                reasons: reasons.to_vec(),
            })
        }
    }

    fn count(&self, color: shakmaty::Color, role: Role) -> usize {
        self.squares
            .iter()
            .flatten()
            .filter(|p| p.color == color && p.role == role)
            .count()
    }

    fn at(&self, name: &str) -> Option<Piece> {
        self.squares[square_index(name).expect("a valid square name")]
    }

    fn compute_problems(&self) -> Vec<String> {
        let mut out = Vec::new();
        let white_kings = self.count(shakmaty::Color::White, Role::King);
        let black_kings = self.count(shakmaty::Color::Black, Role::King);
        if white_kings != 1 {
            out.push(format!(
                "White needs exactly one king but has {white_kings}."
            ));
        }
        if black_kings != 1 {
            out.push(format!(
                "Black needs exactly one king but has {black_kings}."
            ));
        }

        let bad_pawns: Vec<String> = (0..64)
            .filter(|&i| {
                matches!(self.squares[i], Some(p) if p.role == Role::Pawn) && !(8..56).contains(&i)
            })
            .map(square_name)
            .collect();
        if !bad_pawns.is_empty() {
            out.push(format!(
                "Pawns cannot stand on rank 1 or rank 8 (found on {}).",
                bad_pawns.join(", ")
            ));
        }

        for right in self.castling.chars() {
            if let Some(problem) = self.castling_problem(right) {
                out.push(problem);
            }
        }

        if let Some(problem) = self.en_passant_problem() {
            out.push(problem);
        }

        if white_kings == 1 && black_kings == 1 && bad_pawns.is_empty() {
            let idle = self.turn.opposite();
            if self.king_is_attacked(idle) {
                out.push(format!(
                    "{idle_name} is in check but it is {turn_name} to move. {idle_name} cannot leave its own king in check.",
                    idle_name = idle.name(),
                    turn_name = self.turn.name()
                ));
            }
        }
        out
    }

    /// Is `side`'s king attacked by the other side's pieces, whoever is to move? Needs exactly one king for `side`.
    fn king_is_attacked(&self, side: Color) -> bool {
        let mut board = Board::empty();
        for (i, piece) in self.squares.iter().enumerate() {
            if let Some(p) = piece {
                board.set_piece_at(Square::new(i as u32), *p);
            }
        }
        match board.king_of(side.to_shakmaty()) {
            Some(king) => board
                .attacks_to(king, side.opposite().to_shakmaty(), board.occupied())
                .any(),
            None => false,
        }
    }

    fn castling_problem(&self, right: char) -> Option<String> {
        match right {
            'K' => self.castling_requires(right, 'K', "e1", 'R', "h1", "white"),
            'Q' => self.castling_requires(right, 'K', "e1", 'R', "a1", "white"),
            'k' => self.castling_requires(right, 'k', "e8", 'r', "h8", "black"),
            'q' => self.castling_requires(right, 'k', "e8", 'r', "a8", "black"),
            _ => None,
        }
    }

    fn castling_requires(
        &self,
        right: char,
        king: char,
        king_square: &str,
        rook: char,
        rook_square: &str,
        color: &str,
    ) -> Option<String> {
        let is = |square: &str, letter: char| self.at(square).map(|p| p.char()) == Some(letter);
        if is(king_square, king) && is(rook_square, rook) {
            return None;
        }
        Some(format!(
            "Castling right {right} needs the {color} king on {king_square} and a {color} rook on {rook_square}."
        ))
    }

    fn en_passant_problem(&self) -> Option<String> {
        let ep = self.en_passant.as_deref()?;
        let file = ep.as_bytes()[0] as char;
        let rank = ep.as_bytes()[1] as char;
        // The pawn that just moved two squares sits beside the target on its own side of the board.
        let white_to_move = self.turn == Color::White;
        let target_rank = if white_to_move { '6' } else { '3' };
        if rank != target_rank {
            return Some(format!(
                "The en-passant square {ep} is not a real target: with {} to move it must be on rank {target_rank}.",
                self.turn.name()
            ));
        }
        let pawn_rank = if white_to_move { '5' } else { '4' };
        let start_rank = if white_to_move { '7' } else { '2' };
        let pawn = if white_to_move { 'p' } else { 'P' };
        let mut why = Vec::new();
        if self.at(ep).is_some() {
            why.push(format!("the square {ep} is occupied"));
        }
        let start = format!("{file}{start_rank}");
        if self.at(&start).is_some() {
            why.push(format!("the square {start} is occupied"));
        }
        let pawn_square = format!("{file}{pawn_rank}");
        if self.at(&pawn_square).map(|p| p.char()) != Some(pawn) {
            why.push(format!(
                "there is no {} pawn on {pawn_square}",
                if white_to_move { "black" } else { "white" }
            ));
        }
        if why.is_empty() {
            None
        } else {
            Some(format!(
                "The en-passant square {ep} is not a real target: {}.",
                why.join(", ")
            ))
        }
    }

    // ------------------------------------------------------------------ rules (delegated to shakmaty)

    /// The rules engine's view of this position. Only built for a legal position.
    // The large error type belongs to shakmaty's `ignore_*` helpers, which we only chain and then flatten to a String.
    #[allow(clippy::result_large_err)]
    fn rules(&self) -> Result<&Chess> {
        self.require_legal()?;
        let built = self.rules.get_or_init(|| {
            let fen = Fen::from_ascii(self.fen().as_bytes()).map_err(|e| e.to_string())?;
            // Our own checks above are the definition of "legal" here. shakmaty is stricter in a few corners
            // (too much material, odd checks), so those are let through, as they were with the Java library.
            fen.into_position::<Chess>(CastlingMode::Standard)
                .or_else(|e| e.ignore_invalid_castling_rights())
                .or_else(|e| e.ignore_invalid_ep_square())
                .or_else(|e| e.ignore_too_much_material())
                .or_else(|e| e.ignore_impossible_check())
                .map_err(|e| format!("The rules engine rejected the position: {:?}.", e.kinds()))
        });
        built
            .as_ref()
            .map_err(|reason| ChessError::IllegalPosition {
                reasons: vec![reason.clone()],
            })
    }

    /// All legal moves in UCI, sorted. Empty when the game is over. Requires a legal position.
    pub fn legal_moves(&self) -> Result<&[String]> {
        let rules = self.rules()?;
        Ok(self.legal.get_or_init(|| {
            let mut moves: Vec<String> = rules
                .legal_moves()
                .iter()
                .map(|m| m.to_uci(CastlingMode::Standard).to_string())
                .collect();
            moves.sort();
            moves
        }))
    }

    /// True when the side to move is in check. Requires a legal position.
    pub fn is_check(&self) -> Result<bool> {
        Ok(self.rules()?.is_check())
    }

    /// The square of the checked king, or `None` when the side to move is not in check. Requires a legal position.
    pub fn check_square(&self) -> Result<Option<String>> {
        let rules = self.rules()?;
        if !rules.is_check() {
            return Ok(None);
        }
        Ok(rules.board().king_of(rules.turn()).map(|sq| sq.to_string()))
    }

    /// How the game stands: checkmate, stalemate, insufficient material or the seventy-five-move rule.
    /// `None` while play can continue and for an illegal position.
    pub fn result(&self) -> Option<GameResult> {
        if !self.is_legal() {
            return None;
        }
        let rules = self.rules().ok()?;
        let no_moves = self.legal_moves().ok()?.is_empty();
        let check = rules.is_check();
        if no_moves && check {
            return Some(GameResult::win_for(
                self.turn.opposite(),
                Termination::Checkmate,
            ));
        }
        if no_moves {
            return Some(GameResult::draw(Termination::Stalemate));
        }
        if rules.is_insufficient_material() {
            return Some(GameResult::draw(Termination::InsufficientMaterial));
        }
        if self.halfmove_clock >= SEVENTY_FIVE_MOVES_AS_PLIES {
            return Some(GameResult::draw(Termination::SeventyFiveMoveRule));
        }
        None
    }

    /// Could `color` still checkmate the other side with some sequence of legal moves, however much the other side
    /// helped? Used when a clock runs out: a player who flags only loses if the opponent could have mated. Requires a
    /// legal position.
    pub fn has_mating_material(&self, color: Color) -> Result<bool> {
        Ok(!self.rules()?.has_insufficient_material(color.to_shakmaty()))
    }

    /// Plays a move given in UCI (`e2e4`, `e7e8q`).
    ///
    /// Fails with [`ChessError::IllegalPosition`] if this position is not legal, and with
    /// [`ChessError::IllegalMove`] if the text is not a UCI move or the move is not legal here.
    pub fn play(&self, uci: &str) -> Result<MoveOutcome> {
        let legal = self.legal_moves()?;
        let normal = uci.trim().to_ascii_lowercase();
        let refuse = |message: String| ChessError::IllegalMove {
            uci: uci.to_string(),
            message,
            legal_moves: legal.to_vec(),
        };
        if !looks_like_uci(&normal) {
            return Err(refuse(format!(
                "'{uci}' is not a UCI move such as e2e4 or e7e8q."
            )));
        }
        if !legal.contains(&normal) {
            return Err(refuse(format!(
                "The move {normal} is not legal in this position."
            )));
        }
        let rules = self.rules()?;
        let mv = rules
            .legal_moves()
            .into_iter()
            .find(|m| m.to_uci(CastlingMode::Standard).to_string() == normal)
            .ok_or_else(|| refuse(format!("The move {normal} is not legal in this position.")))?;
        let san = SanPlus::from_move(rules.clone(), mv).to_string();
        let mut next = rules.clone();
        next.play_unchecked(mv);
        // FEN always names the en-passant square after a double push, even when no pawn can use it.
        let after =
            Position::from_fen(&Fen::from_position(&next, EnPassantMode::Always).to_string())?;
        Ok(MoveOutcome {
            uci: normal,
            san,
            before: self.clone(),
            after,
        })
    }

    /// The UCI move that SAN text (`Nf3`, `exd5`, `O-O`, `e8=Q+`) names in this position. Check and annotation marks are ignored.
    /// Fails when the text is not SAN, or the move is not legal here, or more than one move fits it.
    pub fn uci_from_san(&self, san: &str) -> Result<String> {
        let rules = self.rules()?;
        let refuse = |message: String| ChessError::IllegalMove {
            uci: san.to_string(),
            message,
            legal_moves: self
                .legal_moves()
                .map(<[String]>::to_vec)
                .unwrap_or_default(),
        };
        let parsed = San::from_ascii(san.trim().as_bytes())
            .map_err(|_| refuse(format!("'{san}' is not a move in standard notation.")))?;
        let mv = parsed
            .to_move(rules)
            .map_err(|_| refuse(format!("The move {san} is not legal in this position.")))?;
        Ok(mv.to_uci(CastlingMode::Standard).to_string())
    }

    /// SAN of a legal move in this position.
    pub fn san(&self, uci: &str) -> Result<String> {
        Ok(self.play(uci)?.san)
    }

    /// Writes a line of UCI moves as SAN, starting from this position. Stops before the first move that is not
    /// legal, so a partly wrong line still yields its valid beginning.
    pub fn san_line<S: AsRef<str>>(&self, uci_moves: &[S]) -> Vec<String> {
        let mut out = Vec::new();
        let mut current = self.clone();
        for uci in uci_moves {
            match current.play(uci.as_ref()) {
                Ok(outcome) => {
                    out.push(outcome.san);
                    current = outcome.after;
                }
                Err(_) => break,
            }
        }
        out
    }

    /// Plays several UCI moves in a row.
    pub fn play_all<S: AsRef<str>>(&self, uci_moves: &[S]) -> Result<Position> {
        let mut current = self.clone();
        for uci in uci_moves {
            current = current.play(uci.as_ref())?.after;
        }
        Ok(current)
    }
}

// ---------------------------------------------------------------------- helpers

/// `[a-h][1-8][a-h][1-8][qrbn]?`
fn looks_like_uci(text: &str) -> bool {
    let b = text.as_bytes();
    (b.len() == 4 || b.len() == 5)
        && (b'a'..=b'h').contains(&b[0])
        && (b'1'..=b'8').contains(&b[1])
        && (b'a'..=b'h').contains(&b[2])
        && (b'1'..=b'8').contains(&b[3])
        && (b.len() == 4 || b"qrbn".contains(&b[4]))
}

fn canonical_castling(field: &str) -> Result<String> {
    if field == "-" {
        return Ok(String::new());
    }
    let mut seen = [false; 4];
    for c in field.chars() {
        match "KQkq".find(c) {
            Some(i) if !seen[i] => seen[i] = true,
            _ => {
                return Err(ChessError::InvalidFen(format!(
                    "The castling field '{field}' must be '-' or a subset of KQkq."
                )));
            }
        }
    }
    Ok("KQkq"
        .chars()
        .zip(seen)
        .filter(|(_, s)| *s)
        .map(|(c, _)| c)
        .collect())
}

fn parse_counter(text: &str, name: &str, minimum: i32) -> Result<u32> {
    match text.parse::<i32>() {
        Ok(value) if value >= minimum => Ok(value as u32),
        _ => Err(ChessError::InvalidFen(format!(
            "The {name} '{text}' is not valid."
        ))),
    }
}
