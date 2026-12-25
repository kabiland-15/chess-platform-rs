//! What a single move does on the board, in chess terms: it checkmates, wins a piece that was left en prise, forks two pieces,
//! pins or skewers along a line, or opens a line for another piece.
//!
//! These are plain geometry and material counting, with no engine. They say what a move *is*, not whether it was good: the
//! classifier ([`crate::classify`]) decides what that means, from whose move it was and what the engine thought. Each rule is
//! written out here so nobody has to guess how a label was decided, and none of them is taken from another project's code.
//!
//! Every hit has a score from 0 to 100. It is a rule-based strength of evidence, **not a probability**: each rule starts from a
//! base for the shape it found and adds points for the facts that make the shape matter (it attacks the king, the attacker
//! cannot be taken, the target is undefended). The facts that produced the score are listed in [`Hit::basis`].

use chess_core::{Board, Color, PieceType, Position, piece_value};
use serde::{Deserialize, Serialize};

/// The kinds of thing a move can be. The numbers are permanent: they are stored, so a number is never reused or changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Motif {
    Mate,
    BackRank,
    Hanging,
    Fork,
    Pin,
    Skewer,
    Discovered,
}

impl Motif {
    pub const ALL: [Motif; 7] = [
        Motif::Mate,
        Motif::BackRank,
        Motif::Hanging,
        Motif::Fork,
        Motif::Pin,
        Motif::Skewer,
        Motif::Discovered,
    ];

    pub fn code(self) -> u16 {
        match self {
            Motif::Mate => 1,
            Motif::BackRank => 2,
            Motif::Hanging => 3,
            Motif::Fork => 4,
            Motif::Pin => 5,
            Motif::Skewer => 6,
            Motif::Discovered => 7,
        }
    }

    pub fn from_code(code: u16) -> Option<Motif> {
        Motif::ALL.into_iter().find(|m| m.code() == code)
    }

    pub fn key(self) -> &'static str {
        match self {
            Motif::Mate => "mate",
            Motif::BackRank => "back_rank",
            Motif::Hanging => "hanging_piece",
            Motif::Fork => "fork",
            Motif::Pin => "pin",
            Motif::Skewer => "skewer",
            Motif::Discovered => "discovered_attack",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Motif::Mate => "Checkmate",
            Motif::BackRank => "Back-rank mate",
            Motif::Hanging => "Piece left to be taken",
            Motif::Fork => "Fork",
            Motif::Pin => "Pin",
            Motif::Skewer => "Skewer",
            Motif::Discovered => "Discovered attack",
        }
    }

    /// What the rule looks for, in words a player can check on the board.
    pub fn definition(self) -> &'static str {
        match self {
            Motif::Mate => "A move that checkmates, or a forced mate the engine announced.",
            Motif::BackRank => {
                "A mate on the first or eighth rank against a king whose escape squares on the next rank are blocked by its own pieces, given along that rank."
            }
            Motif::Hanging => {
                "A capture that wins material by the exchange count: a piece that is not defended enough for the pieces that attack it."
            }
            Motif::Fork => {
                "One piece attacks two pieces at once (the king, or pieces worth more than the attacker or not defended), and cannot itself be taken at a profit."
            }
            Motif::Pin => {
                "A bishop, rook or queen attacks a piece with a more valuable piece (or the king) behind it on the same line, so the front piece cannot move without loss."
            }
            Motif::Skewer => {
                "A bishop, rook or queen attacks a valuable piece (or the king) with another piece behind it on the same line: when the front piece moves, the one behind is lost."
            }
            Motif::Discovered => {
                "A piece moves out of the way and uncovers an attack by a bishop, rook or queen behind it on a valuable piece or the king."
            }
        }
    }
}

/// One thing a move does.
#[derive(Debug, Clone, PartialEq)]
pub struct Hit {
    pub motif: Motif,
    /// 0 to 100: strength of evidence, not a probability.
    pub score: u8,
    /// The squares that matter (the forking piece and its targets, the pinned piece and what is behind it).
    pub squares: Vec<String>,
    /// The facts that gave the score, one short sentence each.
    pub basis: Vec<String>,
}

fn kind_name(kind: PieceType) -> &'static str {
    match kind {
        PieceType::King => "king",
        PieceType::Queen => "queen",
        PieceType::Rook => "rook",
        PieceType::Bishop => "bishop",
        PieceType::Knight => "knight",
        PieceType::Pawn => "pawn",
    }
}

fn is_slider(kind: PieceType) -> bool {
    matches!(kind, PieceType::Queen | PieceType::Rook | PieceType::Bishop)
}

fn capped(score: i32) -> u8 {
    score.clamp(0, 100) as u8
}

/// Can `by` take the piece standing on `square` without losing by the exchange count? A trade at even material counts: a piece
/// that can be swapped off is not forking anything, because the other side simply swaps.
fn can_be_traded_off(board: &Board, square: &str, by: Color) -> bool {
    board
        .attackers(square, by)
        .iter()
        .any(|a| board.see(a, square).is_some_and(|gain| gain >= 0))
}

/// What the move `uci` does when played in `before`. Fails only when the move is not legal there.
pub fn of_move(before: &Position, uci: &str) -> Result<Vec<Hit>, chess_core::ChessError> {
    let played = before.play(uci)?;
    let (from, to) = (&played.uci[0..2], &played.uci[2..4]);
    let after = &played.after;
    let mover = before.turn();
    let enemy = mover.opposite();
    let (bb, ab) = (before.board(), after.board());
    let mut hits = Vec::new();

    // ---- mate, and back-rank mate
    let mates = after
        .result()
        .is_some_and(|r| r.reason == chess_core::Termination::Checkmate);
    if mates {
        hits.push(Hit {
            motif: Motif::Mate,
            score: 95,
            squares: vec![to.to_string()],
            basis: vec!["the move checkmates".into()],
        });
        if let Some(hit) = back_rank(&ab, enemy, mover) {
            hits.push(hit);
        }
    }

    // ---- a capture that wins material by the exchange count (a mating capture is about the mate, not the pawn it took)
    if let (Some(victim), Some(gain)) = (bb.piece_at(to), bb.see(from, to))
        && !mates
        && victim.color == enemy
        && gain >= 100
    {
        let mut score = 65;
        let mut basis = vec![
            format!("takes the {} on {to}", kind_name(victim.kind)),
            format!("wins about {gain} centipawns by the exchange count"),
        ];
        if gain >= 300 {
            score += 15;
            basis.push("a whole piece or more".into());
        }
        if !bb.is_defended(to) {
            score += 10;
            basis.push("the piece was not defended".into());
        }
        hits.push(Hit {
            motif: Motif::Hanging,
            score: capped(score),
            squares: vec![to.to_string()],
            basis,
        });
    }

    // A move that mates is about the mate: the pieces it also happens to attack no longer matter.
    if mates {
        return Ok(hits);
    }

    // ---- what the moved piece attacks from where it stands now
    let Some(piece) = ab.piece_at(to) else {
        return Ok(hits);
    };
    let attacked: Vec<String> = ab
        .attacks_from(to)
        .into_iter()
        .filter(|s| ab.piece_at(s).is_some_and(|m| m.color == enemy))
        .collect();
    // A piece that the enemy can simply take is not forking or pinning anything.
    let safe = piece.kind != PieceType::King && !can_be_traded_off(&ab, to, enemy);
    let uncapturable = ab.attackers(to, enemy).is_empty();

    if safe {
        // ---- fork
        let was_attacked_from_before = bb.attacks_from(from);
        let targets: Vec<(String, PieceType)> = attacked
            .iter()
            .filter_map(|s| ab.piece_at(s).map(|m| (s.clone(), m.kind)))
            .filter(|(s, k)| {
                *k != PieceType::Pawn
                    && (*k == PieceType::King
                        || piece_value(*k) > piece_value(piece.kind)
                        || !ab.is_defended(s))
            })
            .collect();
        let fresh = targets
            .iter()
            .filter(|(s, _)| !was_attacked_from_before.contains(s))
            .count();
        if targets.len() >= 2 && fresh >= 2 {
            let mut score = 60;
            let mut basis = vec![format!(
                "the {} on {to} attacks {}",
                kind_name(piece.kind),
                targets
                    .iter()
                    .map(|(s, k)| format!("the {} on {s}", kind_name(*k)))
                    .collect::<Vec<_>>()
                    .join(" and ")
            )];
            if targets
                .iter()
                .any(|(_, k)| *k == PieceType::King || piece_value(*k) >= 500)
            {
                score += 15;
                basis.push("one of them is the king, a queen or a rook".into());
            }
            if uncapturable {
                score += 10;
                basis.push("nothing can take the attacking piece".into());
            }
            let mut squares = vec![to.to_string()];
            squares.extend(targets.iter().map(|(s, _)| s.clone()));
            hits.push(Hit {
                motif: Motif::Fork,
                score: capped(score),
                squares,
                basis,
            });
        }

        // ---- pin and skewer: a line from the moved slider through one piece to another
        if is_slider(piece.kind) {
            for front_sq in &attacked {
                if !Board::slides_along(piece.kind, to, front_sq) {
                    continue;
                }
                let Some(front) = ab.piece_at(front_sq) else {
                    continue;
                };
                let Some((back_sq, back)) = ab.behind(to, front_sq) else {
                    continue;
                };
                if back.color != enemy
                    || front.kind == PieceType::Pawn && back.kind == PieceType::Pawn
                {
                    continue;
                }
                // Already so before the move (the same piece, the same two pieces on the line)?
                let before_same = bb.piece_at(from).is_some_and(|m| m.kind == piece.kind)
                    && bb.attacks_from(from).contains(front_sq)
                    && bb.behind(from, front_sq).is_some_and(|(s, _)| s == back_sq);
                if before_same {
                    continue;
                }
                let squares = vec![to.to_string(), front_sq.clone(), back_sq.clone()];
                if front.kind == PieceType::King
                    && back.kind != PieceType::King
                    && back.kind != PieceType::Pawn
                    && (!ab.is_defended(&back_sq)
                        || piece_value(back.kind) > piece_value(piece.kind))
                {
                    hits.push(Hit {
                        motif: Motif::Skewer,
                        score: capped(
                            85 + if uncapturable { 5 } else { 0 },
                        ),
                        squares,
                        basis: vec![format!(
                            "checks the king on {front_sq} along a line with the {} on {back_sq} behind it",
                            kind_name(back.kind)
                        )],
                    });
                } else if back.kind == PieceType::King {
                    hits.push(Hit {
                        motif: Motif::Pin,
                        score: capped(80 + if !ab.is_defended(front_sq) { 5 } else { 0 }),
                        squares,
                        basis: vec![format!(
                            "the {} on {front_sq} cannot move: the king is behind it on {back_sq}",
                            kind_name(front.kind)
                        )],
                    });
                } else if piece_value(back.kind) > piece_value(front.kind)
                    && front.kind != PieceType::Pawn
                    && back.kind != PieceType::Pawn
                {
                    hits.push(Hit {
                        motif: Motif::Pin,
                        score: capped(60 + if !ab.is_defended(front_sq) { 10 } else { 0 }),
                        squares,
                        basis: vec![format!(
                            "the {} on {front_sq} stands in front of the more valuable {} on {back_sq}",
                            kind_name(front.kind),
                            kind_name(back.kind)
                        )],
                    });
                } else if piece_value(front.kind) > piece_value(back.kind)
                    && back.kind != PieceType::Pawn
                    && !ab.is_defended(&back_sq)
                {
                    hits.push(Hit {
                        motif: Motif::Skewer,
                        score: 60,
                        squares,
                        basis: vec![format!(
                            "the {} on {front_sq} must move and the undefended {} on {back_sq} behind it falls",
                            kind_name(front.kind),
                            kind_name(back.kind)
                        )],
                    });
                }
            }
        }
    }

    // ---- discovered attack: another slider's line is opened by this piece leaving `from`
    for (t_sq, t_kind) in ab.pieces_of(mover) {
        if !is_slider(t_kind) || t_sq == to {
            continue;
        }
        let was = bb.attacks_from(&t_sq);
        for v_sq in ab.attacks_from(&t_sq) {
            if was.contains(&v_sq) {
                continue;
            }
            let Some(victim) = ab.piece_at(&v_sq) else {
                continue;
            };
            let valuable = victim.kind == PieceType::King || piece_value(victim.kind) >= 300;
            let through_from = ab.behind(&t_sq, from).is_some_and(|(s, _)| s == v_sq);
            if victim.color != enemy || !valuable || !through_from {
                continue;
            }
            let mut score = 60;
            let mut basis = vec![format!(
                "moving from {from} uncovers the {} on {t_sq}, which now attacks the {} on {v_sq}",
                kind_name(t_kind),
                kind_name(victim.kind)
            )];
            if victim.kind == PieceType::King {
                score += 20;
                basis.push("it is check".into());
            }
            if attacked
                .iter()
                .any(|s| ab.piece_at(s).is_some_and(|m| m.kind != PieceType::Pawn) && *s != v_sq)
            {
                score += 10;
                basis.push("the moved piece attacks something as well".into());
            }
            hits.push(Hit {
                motif: Motif::Discovered,
                score: capped(score),
                squares: vec![from.to_string(), t_sq.clone(), v_sq],
                basis,
            });
        }
    }
    Ok(hits)
}

/// A mate on the back rank: the mated king stands on its first rank, every square in front of it on the next rank is held by
/// its own pieces, and the check comes along the rank.
fn back_rank(after: &Board, mated: Color, mating: Color) -> Option<Hit> {
    let king = after.king_square(mated)?;
    let (file, rank) = (king.as_bytes()[0], king.as_bytes()[1]);
    let (home, next) = if mated == Color::White {
        (b'1', b'2')
    } else {
        (b'8', b'7')
    };
    if rank != home {
        return None;
    }
    let walled = [-1i8, 0, 1].iter().all(|d| {
        let f = file as i8 + d;
        if !(b'a' as i8..=b'h' as i8).contains(&f) {
            return true;
        }
        let sq = format!("{}{}", f as u8 as char, next as char);
        after.piece_at(&sq).is_some_and(|m| m.color == mated)
    });
    let checker = after
        .attackers(&king, mating)
        .into_iter()
        .find(|s| s.as_bytes()[1] == home)?;
    walled.then(|| Hit {
        motif: Motif::BackRank,
        score: 90,
        squares: vec![king.clone(), checker],
        basis: vec![format!(
            "the king on {king} is boxed in by its own pieces and checked along the back rank"
        )],
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hits(fen: &str, uci: &str) -> Vec<Hit> {
        of_move(&Position::from_fen(fen).unwrap(), uci).unwrap()
    }
    fn has(h: &[Hit], m: Motif) -> bool {
        h.iter().any(|x| x.motif == m)
    }
    fn get(h: &[Hit], m: Motif) -> &Hit {
        h.iter()
            .find(|x| x.motif == m)
            .unwrap_or_else(|| panic!("no {m:?} in {h:?}"))
    }

    #[test]
    fn the_codes_are_permanent_and_round_trip() {
        let codes: Vec<u16> = Motif::ALL.iter().map(|m| m.code()).collect();
        assert_eq!(
            codes,
            vec![1, 2, 3, 4, 5, 6, 7],
            "never renumber: they are stored"
        );
        for m in Motif::ALL {
            assert_eq!(Motif::from_code(m.code()), Some(m));
        }
        assert_eq!(Motif::from_code(99), None);
    }

    #[test]
    fn a_knight_forks_a_king_and_a_queen() {
        let h = hits("q3k3/8/8/3N4/8/8/8/4K3 w - - 0 1", "d5c7");
        let fork = get(&h, Motif::Fork);
        assert!(
            fork.squares.contains(&"e8".to_string()) && fork.squares.contains(&"a8".to_string())
        );
        assert!(
            fork.score >= 85,
            "king and queen, nothing can take the knight: {fork:?}"
        );
    }

    #[test]
    fn a_fork_by_a_piece_that_can_just_be_taken_is_not_a_fork() {
        let h = hits("q2bk3/8/8/3N4/8/8/8/4K3 w - - 0 1", "d5c7");
        assert!(
            !has(&h, Motif::Fork),
            "the bishop on d8 takes the knight: {h:?}"
        );
    }

    #[test]
    fn attacking_two_pawns_is_not_a_fork() {
        let h = hits("4k3/8/8/4N3/1p3p2/8/8/4K3 w - - 0 1", "e5d3");
        assert!(!has(&h, Motif::Fork), "{h:?}");
    }

    #[test]
    fn a_bishop_pins_a_knight_to_the_king() {
        let h = hits("4k3/8/2n5/8/8/8/8/4KB2 w - - 0 1", "f1b5");
        let pin = get(&h, Motif::Pin);
        assert_eq!(pin.squares, vec!["b5", "c6", "e8"]);
        assert!(pin.score >= 80);
        assert!(!has(&h, Motif::Skewer));
    }

    #[test]
    fn a_check_through_the_queen_is_a_skewer() {
        let h = hits("8/8/8/1q2k3/8/8/8/4K2R w - - 0 1", "h1h5");
        let skewer = get(&h, Motif::Skewer);
        assert_eq!(skewer.squares, vec!["h5", "e5", "b5"]);
        assert!(!has(&h, Motif::Pin) && !has(&h, Motif::Fork));
    }

    #[test]
    fn a_pin_that_was_already_there_is_not_made_by_this_move() {
        // The bishop already pins the knight and only slides along the same diagonal.
        let h = hits("4k3/8/2n5/1B6/8/8/8/4K3 w - - 0 1", "b5a4");
        assert!(!has(&h, Motif::Pin), "{h:?}");
    }

    #[test]
    fn a_knight_moving_away_uncovers_the_rook_on_the_queen() {
        let h = hits("3qk3/8/8/8/3N4/8/8/3RK3 w - - 0 1", "d4f5");
        let d = get(&h, Motif::Discovered);
        assert_eq!(d.squares, vec!["d4", "d1", "d8"]);
    }

    #[test]
    fn a_discovered_check_scores_higher() {
        let quiet = get(
            &hits("3qk3/8/8/8/3N4/8/8/3RK3 w - - 0 1", "d4f5"),
            Motif::Discovered,
        )
        .score;
        let h = hits("4k3/8/8/8/4N3/8/8/4RK2 w - - 0 1", "e4c5");
        let check = get(&h, Motif::Discovered);
        assert!(check.score > quiet, "{} vs {quiet}", check.score);
        assert!(check.basis.iter().any(|b| b.contains("check")));
    }

    #[test]
    fn taking_a_loose_piece_is_a_capture_that_wins_material_and_a_defended_pawn_is_not() {
        let h = hits("4k3/8/8/8/3n4/8/8/3RK3 w - - 0 1", "d1d4");
        let c = get(&h, Motif::Hanging);
        assert!(c.score >= 90, "a whole undefended piece: {c:?}");
        assert!(!has(
            &hits("4k3/8/2p5/3p4/8/8/8/3RK3 w - - 0 1", "d1d5"),
            Motif::Hanging
        ));
    }

    #[test]
    fn a_back_rank_mate_is_both_a_mate_and_a_back_rank_mate() {
        let h = hits("6k1/5ppp/8/8/8/8/8/R3K3 w - - 0 1", "a1a8");
        assert!(has(&h, Motif::Mate) && has(&h, Motif::BackRank), "{h:?}");
    }

    #[test]
    fn a_mate_on_the_back_rank_that_is_not_a_back_rank_mate_is_only_a_mate() {
        // Scholar's mate: the king is on its first rank but the queen mates from f7 and the king is not boxed in by its own pieces.
        let h = hits(
            "r1bqkb1r/pppp1ppp/2n2n2/4p2Q/2B1P3/8/PPPP1PPP/RNB1K1NR w KQkq - 4 4",
            "h5f7",
        );
        assert!(has(&h, Motif::Mate) && !has(&h, Motif::BackRank), "{h:?}");
    }

    #[test]
    fn an_illegal_move_is_an_error_and_a_quiet_move_has_no_hits() {
        assert!(of_move(&Position::start(), "e2e5").is_err());
        assert!(hits(chess_core::START_FEN, "e2e4").is_empty());
    }
}
