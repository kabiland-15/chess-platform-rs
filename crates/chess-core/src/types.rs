use crate::error::{ChessError, Result};

/// The two sides.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Color {
    White,
    Black,
}

impl Color {
    pub fn opposite(self) -> Color {
        match self {
            Color::White => Color::Black,
            Color::Black => Color::White,
        }
    }

    /// The side letter used in FEN: `w` or `b`.
    pub fn fen_char(self) -> char {
        match self {
            Color::White => 'w',
            Color::Black => 'b',
        }
    }

    /// "White" or "Black", for messages.
    pub(crate) fn name(self) -> &'static str {
        match self {
            Color::White => "White",
            Color::Black => "Black",
        }
    }

    pub(crate) fn to_shakmaty(self) -> shakmaty::Color {
        match self {
            Color::White => shakmaty::Color::White,
            Color::Black => shakmaty::Color::Black,
        }
    }
}

/// The six piece kinds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PieceType {
    King,
    Queen,
    Rook,
    Bishop,
    Knight,
    Pawn,
}

impl PieceType {
    /// The lower-case FEN letter.
    pub fn symbol(self) -> char {
        match self {
            PieceType::King => 'k',
            PieceType::Queen => 'q',
            PieceType::Rook => 'r',
            PieceType::Bishop => 'b',
            PieceType::Knight => 'n',
            PieceType::Pawn => 'p',
        }
    }

    /// Parses `k`, `q`, `r`, `b`, `n` or `p`, in either case.
    pub fn from_symbol(text: &str) -> Result<PieceType> {
        let mut chars = text.chars();
        if let (Some(c), None) = (chars.next(), chars.next()) {
            let c = c.to_ascii_lowercase();
            for kind in [
                PieceType::King,
                PieceType::Queen,
                PieceType::Rook,
                PieceType::Bishop,
                PieceType::Knight,
                PieceType::Pawn,
            ] {
                if kind.symbol() == c {
                    return Ok(kind);
                }
            }
        }
        Err(ChessError::InvalidSetup(format!(
            "Unknown piece type '{text}'. Use one of k, q, r, b, n, p."
        )))
    }

    pub(crate) fn to_shakmaty(self) -> shakmaty::Role {
        match self {
            PieceType::King => shakmaty::Role::King,
            PieceType::Queen => shakmaty::Role::Queen,
            PieceType::Rook => shakmaty::Role::Rook,
            PieceType::Bishop => shakmaty::Role::Bishop,
            PieceType::Knight => shakmaty::Role::Knight,
            PieceType::Pawn => shakmaty::Role::Pawn,
        }
    }

    pub(crate) fn from_shakmaty(role: shakmaty::Role) -> PieceType {
        match role {
            shakmaty::Role::King => PieceType::King,
            shakmaty::Role::Queen => PieceType::Queen,
            shakmaty::Role::Rook => PieceType::Rook,
            shakmaty::Role::Bishop => PieceType::Bishop,
            shakmaty::Role::Knight => PieceType::Knight,
            shakmaty::Role::Pawn => PieceType::Pawn,
        }
    }
}

/// One occupied square in a sandbox setup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PiecePlacement {
    pub square: String,
    pub color: Color,
    pub kind: PieceType,
}

/// Castling rights for both sides.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Castling {
    pub white_king_side: bool,
    pub white_queen_side: bool,
    pub black_king_side: bool,
    pub black_queen_side: bool,
}

impl Castling {
    pub const NONE: Castling = Castling {
        white_king_side: false,
        white_queen_side: false,
        black_king_side: false,
        black_queen_side: false,
    };

    /// Canonical FEN letters in `KQkq` order. Empty when there are no rights.
    pub(crate) fn letters(self) -> String {
        let mut s = String::new();
        if self.white_king_side {
            s.push('K');
        }
        if self.white_queen_side {
            s.push('Q');
        }
        if self.black_king_side {
            s.push('k');
        }
        if self.black_queen_side {
            s.push('q');
        }
        s
    }
}

/// A free-form board setup: where every piece stands, who moves, castling rights and the en-passant square.
/// A setup may describe an illegal position. Use [`crate::Position::legality_problems`] to find out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetupSpec {
    pub pieces: Vec<PiecePlacement>,
    pub side_to_move: Color,
    pub castling: Castling,
    pub en_passant: Option<String>,
}

/// How a game ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GameResult {
    pub outcome: Outcome,
    pub reason: Termination,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    WhiteWin,
    BlackWin,
    Draw,
}

impl Outcome {
    /// The PGN result string.
    pub fn score(self) -> &'static str {
        match self {
            Outcome::WhiteWin => "1-0",
            Outcome::BlackWin => "0-1",
            Outcome::Draw => "1/2-1/2",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Termination {
    Checkmate,
    Stalemate,
    InsufficientMaterial,
    SeventyFiveMoveRule,
    Resignation,
    /// A player's clock ran out. A win for the opponent, or a draw if the opponent could not have mated anyway.
    Timeout,
    /// Both players agreed to a draw.
    Agreement,
    /// A player left and did not come back, and the opponent claimed the win.
    Abandonment,
}

impl GameResult {
    pub fn win_for(winner: Color, reason: Termination) -> GameResult {
        GameResult {
            outcome: match winner {
                Color::White => Outcome::WhiteWin,
                Color::Black => Outcome::BlackWin,
            },
            reason,
        }
    }

    pub fn draw(reason: Termination) -> GameResult {
        GameResult {
            outcome: Outcome::Draw,
            reason,
        }
    }
}

// ---------------------------------------------------------------------- squares

/// True for `a1` to `h8`.
pub(crate) fn is_valid_square(name: &str) -> bool {
    let b = name.as_bytes();
    b.len() == 2 && (b'a'..=b'h').contains(&b[0]) && (b'1'..=b'8').contains(&b[1])
}

/// Index 0 is a1, 7 is h1, 63 is h8.
pub(crate) fn square_index(name: &str) -> Result<usize> {
    if !is_valid_square(name) {
        return Err(ChessError::InvalidSetup(format!(
            "'{name}' is not a square. Use a1 to h8."
        )));
    }
    let b = name.as_bytes();
    Ok((b[1] - b'1') as usize * 8 + (b[0] - b'a') as usize)
}

pub(crate) fn square_name(index: usize) -> String {
    let file = (b'a' + (index % 8) as u8) as char;
    let rank = (b'1' + (index / 8) as u8) as char;
    format!("{file}{rank}")
}
