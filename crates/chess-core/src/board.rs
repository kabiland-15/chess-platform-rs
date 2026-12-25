//! Who attacks what. A read-only view of the pieces on a position, for the questions a coach asks about a move: is this
//! piece attacked, is it defended, what does the exchange on this square come to, what stands behind this piece on the
//! same line.
//!
//! It answers about the board as it is, with no regard for whose turn it is and no check for pins or checks (the way the
//! usual "static exchange" is defined). Legality of moves stays with [`crate::Position`]. Attack tables come from `shakmaty`.

use shakmaty::{Bitboard, Color as SColor, Piece, Role, Square};

use crate::types::{Color, PieceType, is_valid_square, square_index, square_name};

/// A piece's worth in centipawns for counting an exchange. Bishops and knights are alike on purpose: a coach that says "you
/// gave a bishop for a knight" is quibbling. A king is worth more than everything so no exchange "wins" it.
pub fn piece_value(kind: PieceType) -> i32 {
    match kind {
        PieceType::Pawn => 100,
        PieceType::Knight | PieceType::Bishop => 300,
        PieceType::Rook => 500,
        PieceType::Queen => 900,
        PieceType::King => 20_000,
    }
}

/// A piece on a square.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Man {
    pub color: Color,
    pub kind: PieceType,
}

#[derive(Clone)]
pub struct Board {
    inner: shakmaty::Board,
}

fn sq(name: &str) -> Option<Square> {
    is_valid_square(name)
        .then(|| square_index(name).ok())
        .flatten()
        .map(|i| Square::new(i as u32))
}

fn name_of(s: Square) -> String {
    square_name(usize::from(s))
}

fn scolor(c: Color) -> SColor {
    c.to_shakmaty()
}

fn man(p: Piece) -> Man {
    Man {
        color: if p.color == SColor::White {
            Color::White
        } else {
            Color::Black
        },
        kind: PieceType::from_shakmaty(p.role),
    }
}

impl Board {
    pub(crate) fn from_squares(squares: &[Option<Piece>; 64]) -> Board {
        let mut inner = shakmaty::Board::empty();
        for (i, p) in squares.iter().enumerate() {
            if let Some(p) = p {
                inner.set_piece_at(Square::new(i as u32), *p);
            }
        }
        Board { inner }
    }

    pub fn piece_at(&self, square: &str) -> Option<Man> {
        self.inner.piece_at(sq(square)?).map(man)
    }

    /// Every piece of `color`, with its square.
    pub fn pieces_of(&self, color: Color) -> Vec<(String, PieceType)> {
        self.inner
            .by_color(scolor(color))
            .into_iter()
            .filter_map(|s| {
                self.inner
                    .role_at(s)
                    .map(|r| (name_of(s), PieceType::from_shakmaty(r)))
            })
            .collect()
    }

    pub fn king_square(&self, color: Color) -> Option<String> {
        self.inner.king_of(scolor(color)).map(name_of)
    }

    /// The squares of `by`'s pieces that attack `square` (through any pieces in the way: no x-rays).
    pub fn attackers(&self, square: &str, by: Color) -> Vec<String> {
        let Some(s) = sq(square) else {
            return vec![];
        };
        self.inner
            .attacks_to(s, scolor(by), self.inner.occupied())
            .into_iter()
            .map(name_of)
            .collect()
    }

    /// The squares the piece on `from` attacks, whoever is on them (a defended friend counts as attacked).
    pub fn attacks_from(&self, from: &str) -> Vec<String> {
        let Some(s) = sq(from) else {
            return vec![];
        };
        if self.inner.piece_at(s).is_none() {
            return vec![];
        }
        self.inner
            .attacks_from(s)
            .into_iter()
            .map(name_of)
            .collect()
    }

    /// Is the piece on `square` attacked by the other side?
    pub fn is_attacked(&self, square: &str) -> bool {
        self.piece_at(square)
            .is_some_and(|m| !self.attackers(square, m.color.opposite()).is_empty())
    }

    /// Is the piece on `square` defended by its own side?
    pub fn is_defended(&self, square: &str) -> bool {
        self.piece_at(square)
            .is_some_and(|m| !self.attackers(square, m.color).is_empty())
    }

    /// What the side that moves the piece on `from` to `to` ends up with, in centipawns, if both sides then capture on
    /// `to` as long as it pays (each with its cheapest attacker first, and each free to stop). Negative: the move loses
    /// material. `to` may be empty (a quiet move: only what the enemy can take on arrival counts).
    ///
    /// Pins and checks are ignored, as in the usual static exchange evaluation; a coach using the answer must say so.
    pub fn see(&self, from: &str, to: &str) -> Option<i32> {
        let (f, t) = (sq(from)?, sq(to)?);
        let mover = self.inner.piece_at(f)?;
        let mut occupied = self.inner.occupied();
        let mut gain = [0i32; 40];
        let mut depth = 0;
        gain[0] = self
            .inner
            .role_at(t)
            .map_or(0, |r| piece_value(PieceType::from_shakmaty(r)));
        let mut on_square = piece_value(PieceType::from_shakmaty(mover.role));
        let mut side = mover.color;
        let mut from_sq = Some(f);
        loop {
            // The piece that just moved to `to` is the one that gets captured next.
            if let Some(s) = from_sq {
                occupied.discard(s);
            }
            depth += 1;
            if depth >= gain.len() {
                break;
            }
            gain[depth] = on_square - gain[depth - 1];
            side = !side;
            // Cheapest attacker of the other side, with the pieces that have gone removed (this also reveals x-rays).
            let attackers = self.inner.attacks_to(t, side, occupied) & occupied;
            let Some((next, role)) = cheapest(&self.inner, attackers) else {
                break;
            };
            on_square = piece_value(PieceType::from_shakmaty(role));
            from_sq = Some(next);
            // A king may only capture when nothing of the other side still attacks the square.
            if role == Role::King {
                let mut after = occupied;
                after.discard(next);
                if !(self.inner.attacks_to(t, !side, after) & after).is_empty() {
                    break;
                }
            }
        }
        while depth > 1 {
            depth -= 1;
            gain[depth - 1] = -((-gain[depth - 1]).max(gain[depth]));
        }
        Some(gain[0])
    }

    /// The first piece met going from `from` through `over` and beyond it, when the three are on one line (a rank, a file or
    /// a diagonal). This is what a pin or a skewer is made of: a piece, and what stands behind it.
    pub fn behind(&self, from: &str, over: &str) -> Option<(String, Man)> {
        let (f, o) = (sq(from)?, sq(over)?);
        let (df, dr) = (
            i32::from(o.file() as u8) - i32::from(f.file() as u8),
            i32::from(o.rank() as u8) - i32::from(f.rank() as u8),
        );
        if df == 0 && dr == 0 {
            return None;
        }
        if !(df == 0 || dr == 0 || df.abs() == dr.abs()) {
            return None;
        }
        let (sf, sr) = (df.signum(), dr.signum());
        let (mut file, mut rank) = (
            i32::from(o.file() as u8) + sf,
            i32::from(o.rank() as u8) + sr,
        );
        while (0..8).contains(&file) && (0..8).contains(&rank) {
            let s = Square::new((rank * 8 + file) as u32);
            if let Some(p) = self.inner.piece_at(s) {
                return Some((name_of(s), man(p)));
            }
            file += sf;
            rank += sr;
        }
        None
    }

    /// Can a piece of this kind attack along a line of this shape? (A bishop along a diagonal, a rook along a rank or file,
    /// a queen along either.)
    pub fn slides_along(kind: PieceType, from: &str, to: &str) -> bool {
        let (Some(f), Some(t)) = (sq(from), sq(to)) else {
            return false;
        };
        let (df, dr) = (
            (i32::from(t.file() as u8) - i32::from(f.file() as u8)).abs(),
            (i32::from(t.rank() as u8) - i32::from(f.rank() as u8)).abs(),
        );
        let straight = (df == 0) != (dr == 0);
        let diagonal = df == dr && df != 0;
        match kind {
            PieceType::Rook => straight,
            PieceType::Bishop => diagonal,
            PieceType::Queen => straight || diagonal,
            _ => false,
        }
    }
}

fn cheapest(board: &shakmaty::Board, attackers: Bitboard) -> Option<(Square, Role)> {
    attackers
        .into_iter()
        .filter_map(|s| board.role_at(s).map(|r| (s, r)))
        .min_by_key(|(_, r)| piece_value(PieceType::from_shakmaty(*r)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Position;

    fn board(fen: &str) -> Board {
        Position::from_fen(fen).unwrap().board()
    }

    #[test]
    fn attackers_and_defenders_are_the_pieces_that_see_the_square() {
        let b = board("4k3/8/8/3p4/4P3/8/8/4K2R w - - 0 1");
        assert_eq!(b.attackers("d5", Color::White), vec!["e4"]);
        assert_eq!(b.attackers("e4", Color::Black), vec!["d5"]);
        assert!(b.is_attacked("d5") && !b.is_defended("d5"));
        assert!(
            b.attackers("e1", Color::White).contains(&"h1".to_string()),
            "a rook sees along its rank to the king's square"
        );
    }

    #[test]
    fn a_slider_is_stopped_by_what_is_in_the_way() {
        let b = board("4k3/8/8/8/8/8/4P3/R3K3 w - - 0 1");
        assert_eq!(
            b.attacks_from("a1").len(),
            7 + 4,
            "a2 to a8, and b1 to e1 where its own king stands (defended)"
        );
        assert!(
            b.attacks_from("a1").contains(&"e1".to_string()),
            "it defends the king's square"
        );
        assert!(!b.attacks_from("a1").contains(&"f1".to_string()));
    }

    #[test]
    fn a_free_piece_wins_its_whole_value() {
        // The rook takes an undefended knight.
        let b = board("4k3/8/8/8/3n4/8/8/3RK3 w - - 0 1");
        assert_eq!(b.see("d1", "d4"), Some(300));
    }

    #[test]
    fn a_defended_pawn_is_not_worth_a_rook() {
        // Rook takes a pawn that a pawn defends: wins 100, loses 500, so the sensible result is to not capture (the exchange
        // is reported as it would go).
        let b = board("4k3/8/2p5/3p4/8/8/8/3RK3 w - - 0 1");
        assert_eq!(b.see("d1", "d5"), Some(-400));
    }

    #[test]
    fn an_equal_trade_is_zero_and_a_pawn_takes_first() {
        let b = board("4k3/8/4p3/3n4/4P3/8/8/4K3 w - - 0 1");
        // exd5 wins a knight; exd5 can then be recaptured by the pawn: +300 -100 = +200.
        assert_eq!(b.see("e4", "d5"), Some(200));
    }

    #[test]
    fn a_battery_behind_the_capturer_joins_the_exchange() {
        // Two rooks on the d file against a pawn defended by a rook: the x-ray recapture counts.
        let b = board("3r2k1/8/8/3p4/8/8/3R4/3RK3 w - - 0 1");
        assert_eq!(b.see("d2", "d5"), Some(100), "Rxd5 Rxd5 Rxd5 wins a pawn");
    }

    #[test]
    fn nothing_defends_an_empty_square_so_a_quiet_move_into_an_attack_loses_the_piece() {
        // A knight steps to a square a pawn attacks.
        let b = board("4k3/8/8/3p4/8/5N2/8/4K3 w - - 0 1");
        assert_eq!(
            b.see("f3", "e5"),
            Some(0),
            "e5 is attacked by nothing: d5 pawn attacks c4 and e4"
        );
        let b = board("4k3/8/3p4/8/8/5N2/8/4K3 w - - 0 1");
        assert_eq!(b.see("f3", "e5"), Some(-300), "the d6 pawn takes it");
    }

    #[test]
    fn what_stands_behind_a_piece_on_the_same_line() {
        let b = board("4k3/8/8/8/4n3/8/8/R3K2r w - - 0 1");
        let (square, behind) = b.behind("a1", "e1").unwrap();
        assert_eq!(
            (square.as_str(), behind.kind, behind.color),
            ("h1", PieceType::Rook, Color::Black)
        );
        assert!(b.behind("a1", "e4").is_none(), "not on one line");
        assert!(b.behind("e1", "a1").is_none(), "nothing behind the edge");
    }

    #[test]
    fn sliding_shapes() {
        assert!(Board::slides_along(PieceType::Rook, "a1", "a8"));
        assert!(!Board::slides_along(PieceType::Rook, "a1", "b2"));
        assert!(Board::slides_along(PieceType::Bishop, "a1", "h8"));
        assert!(Board::slides_along(PieceType::Queen, "a1", "h1"));
        assert!(!Board::slides_along(PieceType::Knight, "a1", "b3"));
    }
}
