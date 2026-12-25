//! From an analysed game to the moves worth talking about, and what each of them was.
//!
//! A **finding** is one move of a player's that gave away something real: it lost at least 50 centipawns *and* at least
//! [`MIN_WIN_LOSS`] points of winning chances (so losing a little when already far ahead is not one). Each finding carries
//! **tags**: the motifs ([`crate::motifs`]) of the move the engine preferred ("missed") or of the reply the engine would
//! have made ("allowed"). A finding whose move shows no motif stays untagged. The coach does not invent a reason to fill the gap.
//!
//! What it can see, and what it cannot: the stored evaluation has the engine's best move for each position, so a tag
//! describes the *one* move that followed, not a line. A fork the engine would have set up in two moves is not found. Nothing
//! here decides *why* a person played what they played; a tag says what the better move did, or what the played move allowed.

use chess_core::score::{GOOD_BELOW, INACCURACY_BELOW, MATE_VALUE, MISTAKE_BELOW};
use chess_core::{Color, PieceType, Position};
use serde::{Deserialize, Serialize};

use crate::analysis::{AnalyseError, PlyEval, positions};
use crate::motifs::{self, Hit, Motif};
use crate::ports::SourceMove;
use crate::summary::{Phase, phase_of};
use crate::winprob::win_percent;

/// Bump when a rule, a threshold or a score changes (or something derived from them, such as the counters, is added). Games classified with an older version are classified again from their
/// stored evaluations (no engine needed).
pub const CLASSIFIER_VERSION: u32 = 4;
/// A move must also have changed the winning chances by this many percentage points to be a finding.
pub const MIN_WIN_LOSS: f64 = 2.0;
/// A tag weaker than this is not kept.
pub const MIN_TAG_SCORE: u8 = 50;
/// An evaluation at least this large is a forced mate (the engine's "mate in n" is `MATE_VALUE - n`).
pub(crate) const MATE_FLOOR: i32 = MATE_VALUE - 1000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Role {
    /// The engine's move had the motif and the player did not play it.
    Missed,
    /// The engine's reply to the player's move had the motif.
    Allowed,
}

impl Role {
    /// Permanent, stored.
    pub fn code(self) -> u8 {
        match self {
            Role::Missed => 1,
            Role::Allowed => 2,
        }
    }

    pub fn from_code(code: u8) -> Option<Role> {
        match code {
            1 => Some(Role::Missed),
            2 => Some(Role::Allowed),
            _ => None,
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Role::Missed => "MISSED",
            Role::Allowed => "ALLOWED",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Tag {
    pub motif: Motif,
    pub role: Role,
    /// 0 to 100: strength of evidence from the rules, not a probability.
    pub score: u8,
    /// The move that shows it, in SAN: the engine's move ("missed") or its reply ("allowed").
    #[serde(rename = "move")]
    pub shown_by: String,
    pub squares: Vec<String>,
    /// The facts the score rests on.
    pub basis: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Finding {
    /// 1 is White's first move.
    pub ply: u32,
    pub subject: String,
    /// `WHITE` or `BLACK`.
    pub side: String,
    pub uci: String,
    pub san: String,
    #[serde(rename = "bestUci", skip_serializing_if = "Option::is_none")]
    pub best_uci: Option<String>,
    #[serde(rename = "bestSan", skip_serializing_if = "Option::is_none")]
    pub best_san: Option<String>,
    /// `OPENING`, `MIDDLEGAME` or `ENDGAME`.
    pub phase: String,
    /// `Inaccuracy`, `Mistake` or `Blunder`, by the same centipawn limits as the board.
    pub grade: String,
    #[serde(rename = "cpLoss")]
    pub cp_loss: i32,
    /// Percentage points of winning chances given away.
    #[serde(rename = "winLoss")]
    pub win_loss: f64,
    /// The engine's value of the position before and after the move, from the mover's side (a forced mate is about 100000).
    #[serde(rename = "evalBefore")]
    pub eval_before: i32,
    #[serde(rename = "evalAfter")]
    pub eval_after: i32,
    pub tags: Vec<Tag>,
}

/// What a move cost, if it cost enough to be a finding: centipawns and percentage points of winning chances, from the mover's
/// side. The one place the threshold lives, so the counters and the findings can never disagree about what a failure is.
pub(crate) fn finding_loss(before: i32, after: i32) -> Option<(i32, f64)> {
    let cp_loss = (before - after).max(0);
    let win_loss = (win_percent(before) - win_percent(after)).max(0.0);
    (cp_loss >= GOOD_BELOW && win_loss >= MIN_WIN_LOSS).then_some((cp_loss, win_loss))
}

fn grade_of(cp_loss: i32) -> &'static str {
    if cp_loss >= MISTAKE_BELOW {
        "Blunder"
    } else if cp_loss >= INACCURACY_BELOW {
        "Mistake"
    } else {
        "Inaccuracy"
    }
}

fn phase_name(p: Phase) -> &'static str {
    p.key()
}

fn severity_bonus(grade: &str) -> i32 {
    match grade {
        "Blunder" => 10,
        "Mistake" => 0,
        _ => -15,
    }
}

/// Everything a game yields besides its evaluations.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Classified {
    pub findings: Vec<Finding>,
    pub features: Option<GameFeatures>,
}

/// Finds the findings of the sides that have a person behind them. `subjects` is who played White and Black (`None` for the
/// computer, whose mistakes are nobody's to coach).
pub fn classify(
    start_fen: &str,
    moves: &[SourceMove],
    evals: &[PlyEval],
    subjects: (Option<&str>, Option<&str>),
) -> Result<Classified, AnalyseError> {
    if evals.len() != moves.len() + 1 {
        return Err(AnalyseError::Unreadable(format!(
            "{} evaluations for {} moves",
            evals.len(),
            moves.len()
        )));
    }
    let all = positions(start_fen, moves)?;
    let mut findings = Vec::new();
    for (i, m) in moves.iter().enumerate() {
        let mover = all[i].turn();
        let Some(subject) = (if mover == Color::White {
            subjects.0
        } else {
            subjects.1
        }) else {
            continue;
        };
        if evals[i].best.as_deref() == Some(m.uci.as_str()) {
            continue;
        }
        let sign = if mover == Color::White { 1 } else { -1 };
        let (before, after) = (sign * evals[i].value, sign * evals[i + 1].value);
        let Some((cp_loss, win_loss)) = finding_loss(before, after) else {
            continue;
        };
        let grade = grade_of(cp_loss);
        let san = all[i]
            .san(&m.uci)
            .map_err(|e| AnalyseError::Unreadable(e.to_string()))?;
        let best_san = evals[i].best.as_deref().and_then(|b| all[i].san(b).ok());
        let mut tags = Vec::new();
        // What the engine would have done.
        if let Some(best) = evals[i].best.as_deref() {
            collect(&mut tags, Role::Missed, &all[i], best, grade, before, after);
        }
        // What it would have done in reply.
        if let Some(reply) = evals[i + 1].best.as_deref() {
            collect(
                &mut tags,
                Role::Allowed,
                &all[i + 1],
                reply,
                grade,
                before,
                after,
            );
        }
        tags.retain(|t| t.score >= MIN_TAG_SCORE);
        tags.sort_by(|a, b| b.score.cmp(&a.score).then(a.motif.cmp(&b.motif)));
        findings.push(Finding {
            ply: i as u32 + 1,
            subject: subject.to_string(),
            side: if mover == Color::White {
                "WHITE"
            } else {
                "BLACK"
            }
            .into(),
            uci: m.uci.clone(),
            san,
            best_uci: evals[i].best.clone(),
            best_san,
            phase: phase_name(phase_of(&all[i].fen(), i)).into(),
            grade: grade.into(),
            cp_loss,
            win_loss: (win_loss * 100.0).round() / 100.0,
            eval_before: before,
            eval_after: after,
            tags,
        });
    }
    Ok(Classified {
        findings,
        features: features(start_fen, moves, &all),
    })
}

/// Adds the tags the move `uci`, played in `position`, deserves. A tag is added once per (motif, role), keeping the strongest.
fn collect(
    tags: &mut Vec<Tag>,
    role: Role,
    position: &Position,
    uci: &str,
    grade: &str,
    before: i32,
    after: i32,
) {
    let shown_by = position.san(uci).unwrap_or_else(|_| uci.to_string());
    let mut put = |hit: Hit| {
        let score = (i32::from(hit.score) + severity_bonus(grade)).clamp(0, 100) as u8;
        if let Some(have) = tags
            .iter_mut()
            .find(|t| t.motif == hit.motif && t.role == role)
        {
            if score > have.score {
                have.score = score;
                have.squares = hit.squares;
                have.basis = hit.basis;
                have.shown_by = shown_by.clone();
            }
            return;
        }
        tags.push(Tag {
            motif: hit.motif,
            role,
            score,
            shown_by: shown_by.clone(),
            squares: hit.squares,
            basis: hit.basis,
        });
    };
    let mut found_mate = false;
    for hit in motifs::of_move(position, uci).unwrap_or_default() {
        found_mate |= hit.motif == Motif::Mate;
        put(hit);
    }
    // A forced mate the engine announced, further away than one move.
    if !found_mate {
        let (mated, distance) = match role {
            Role::Missed if before >= MATE_FLOOR && after < MATE_FLOOR => {
                (true, MATE_VALUE - before)
            }
            Role::Allowed if after <= -MATE_FLOOR && before > -MATE_FLOOR => {
                (true, MATE_VALUE + after)
            }
            _ => (false, 0),
        };
        if mated {
            put(Hit {
                motif: Motif::Mate,
                score: 85,
                squares: vec![],
                basis: vec![format!(
                    "the engine saw a forced mate in {}",
                    distance.max(1)
                )],
            });
        }
    }
}

// ---------------------------------------------------------------------- features

/// How a side played the opening and early middlegame. Descriptive counts, not mistakes: nobody is told they did it wrong.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SideFeatures {
    /// The move number (of this side's own moves) on which it castled.
    #[serde(rename = "castledOnMove", skip_serializing_if = "Option::is_none")]
    pub castled_on_move: Option<u32>,
    /// Queen moves among its first ten.
    #[serde(rename = "queenMovesFirst10")]
    pub queen_moves_first_10: u32,
    /// Of its four knights and bishops, how many had left their starting squares after its tenth move. `None` when it made fewer.
    #[serde(
        rename = "minorsDevelopedBy10",
        skip_serializing_if = "Option::is_none"
    )]
    pub minors_developed_by_10: Option<u32>,
    /// After its fifteenth move: has it not castled and does the king still stand on the d, e or f file? `None` when it made fewer.
    #[serde(rename = "kingInCentreAt15", skip_serializing_if = "Option::is_none")]
    pub king_in_centre_at_15: Option<bool>,
    /// Groups of pawns on neighbouring files, counted after 30 half moves. `None` when the game was shorter.
    #[serde(rename = "pawnIslandsAt30", skip_serializing_if = "Option::is_none")]
    pub pawn_islands_at_30: Option<u32>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct GameFeatures {
    pub white: SideFeatures,
    pub black: SideFeatures,
}

fn pawn_islands(position: &Position, color: Color) -> u32 {
    let mut files = [false; 8];
    for p in position.pieces() {
        if p.color == color && p.kind == PieceType::Pawn {
            files[(p.square.as_bytes()[0] - b'a') as usize] = true;
        }
    }
    let mut islands = 0;
    let mut in_island = false;
    for has in files {
        if has && !in_island {
            islands += 1;
        }
        in_island = has;
    }
    islands
}

fn minors_developed(position: &Position, color: Color) -> u32 {
    let homes: [(&str, PieceType); 4] = if color == Color::White {
        [
            ("b1", PieceType::Knight),
            ("g1", PieceType::Knight),
            ("c1", PieceType::Bishop),
            ("f1", PieceType::Bishop),
        ]
    } else {
        [
            ("b8", PieceType::Knight),
            ("g8", PieceType::Knight),
            ("c8", PieceType::Bishop),
            ("f8", PieceType::Bishop),
        ]
    };
    let board = position.board();
    homes
        .iter()
        .filter(|(sq, kind)| {
            !board
                .piece_at(sq)
                .is_some_and(|m| m.color == color && m.kind == *kind)
        })
        .count() as u32
}

/// Only for games from the standard start: the home squares mean nothing from a set-up position.
fn features(start_fen: &str, moves: &[SourceMove], all: &[Position]) -> Option<GameFeatures> {
    if start_fen != chess_core::START_FEN {
        return None;
    }
    let mut out = GameFeatures::default();
    for (i, m) in moves.iter().enumerate() {
        let white = i % 2 == 0;
        let color = if white { Color::White } else { Color::Black };
        let side = if white {
            &mut out.white
        } else {
            &mut out.black
        };
        let number = (i / 2) as u32 + 1;
        if let Some(from) = m.uci.get(0..2)
            && all[i]
                .board()
                .piece_at(from)
                .is_some_and(|p| p.kind == PieceType::Queen)
            && number <= 10
        {
            side.queen_moves_first_10 += 1;
        }
        if side.castled_on_move.is_none() && all[i].san(&m.uci).is_ok_and(|s| s.starts_with("O-O"))
        {
            side.castled_on_move = Some(number);
        }
        let after = &all[i + 1];
        if number == 10 {
            side.minors_developed_by_10 = Some(minors_developed(after, color));
        }
        if number == 15 {
            let king = after.board().king_square(color);
            side.king_in_centre_at_15 = Some(
                side.castled_on_move.is_none()
                    && king.is_some_and(|k| matches!(k.as_bytes()[0], b'd' | b'e' | b'f')),
            );
        }
        if i + 1 == 30 {
            out.white.pawn_islands_at_30 = Some(pawn_islands(after, Color::White));
            out.black.pawn_islands_at_30 = Some(pawn_islands(after, Color::Black));
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chess_core::START_FEN;

    fn mv(u: &str) -> SourceMove {
        SourceMove {
            uci: u.into(),
            think_ms: None,
        }
    }
    fn ev(value: i32, best: Option<&str>) -> PlyEval {
        PlyEval {
            value,
            best: best.map(String::from),
            depth: 12,
        }
    }

    /// 1.f3 e5 2.g4 Qh4#, with the engine's opinion written in by hand.
    fn fools_mate() -> (Vec<SourceMove>, Vec<PlyEval>) {
        (
            vec![mv("f2f3"), mv("e7e5"), mv("g2g4"), mv("d8h4")],
            vec![
                ev(0, Some("e2e4")),
                ev(-60, Some("e7e5")),
                ev(-10, Some("e2e4")),
                ev(-MATE_VALUE + 1, Some("d8h4")),
                ev(-MATE_VALUE, None),
            ],
        )
    }

    #[test]
    fn walking_into_a_mate_in_one_is_a_blunder_that_allowed_mate() {
        let (moves, evals) = fools_mate();
        let c = classify(START_FEN, &moves, &evals, (Some("alice"), Some("bob"))).unwrap();
        let f = c
            .findings
            .iter()
            .find(|f| f.ply == 3)
            .expect("2.g4 is a finding");
        assert_eq!(
            (f.side.as_str(), f.subject.as_str(), f.grade.as_str()),
            ("WHITE", "alice", "Blunder")
        );
        assert_eq!(f.san, "g4");
        assert_eq!(f.best_san.as_deref(), Some("e4"));
        let mate = f
            .tags
            .iter()
            .find(|t| t.motif == Motif::Mate)
            .expect("mate tag");
        assert_eq!((mate.role, mate.shown_by.as_str()), (Role::Allowed, "Qh4#"));
        assert!(mate.score >= 95, "{mate:?}");
        // Black played the mating move, which is the engine's own: nothing to say about it.
        assert!(c.findings.iter().all(|f| f.ply != 4));
    }

    #[test]
    fn the_first_move_f3_is_a_small_loss_with_no_reason_given() {
        let (moves, evals) = fools_mate();
        let c = classify(START_FEN, &moves, &evals, (Some("alice"), Some("bob"))).unwrap();
        // 1.f3 gave away 60 centipawns: an inaccuracy that shows no motif, and is left untagged.
        let f = c.findings.iter().find(|f| f.ply == 1).expect("1.f3");
        assert_eq!(f.grade, "Inaccuracy");
        assert!(
            f.tags.is_empty(),
            "an unexplained loss stays unexplained: {:?}",
            f.tags
        );
    }

    #[test]
    fn only_the_sides_with_a_person_behind_them_are_coached() {
        let (moves, evals) = fools_mate();
        let c = classify(START_FEN, &moves, &evals, (None, Some("bob"))).unwrap();
        assert!(c.findings.iter().all(|f| f.subject == "bob"));
        assert!(
            classify(START_FEN, &moves, &evals, (None, None))
                .unwrap()
                .findings
                .is_empty()
        );
    }

    #[test]
    fn a_small_loss_when_far_ahead_is_not_a_finding() {
        // +900 to +840: 60 centipawns, but the chances barely move.
        let moves = vec![mv("e2e4"), mv("e7e5")];
        let evals = vec![ev(900, Some("d2d4")), ev(840, Some("g1f3")), ev(840, None)];
        let c = classify(START_FEN, &moves, &evals, (Some("a"), Some("b"))).unwrap();
        assert!(c.findings.is_empty(), "{:?}", c.findings);
    }

    #[test]
    fn missing_a_mate_in_one_is_tagged_missed_mate() {
        // White to move can play Ra8# but plays Ra7.
        let fen = "6k1/5ppp/8/8/8/8/8/R3K3 w - - 0 1";
        let moves = vec![mv("a1a7")];
        let evals = vec![ev(MATE_VALUE - 1, Some("a1a8")), ev(300, None)];
        let c = classify(fen, &moves, &evals, (Some("w"), Some("b"))).unwrap();
        let f = &c.findings[0];
        assert_eq!(f.grade, "Blunder");
        let kinds: Vec<(Motif, Role)> = f.tags.iter().map(|t| (t.motif, t.role)).collect();
        assert!(kinds.contains(&(Motif::Mate, Role::Missed)), "{kinds:?}");
        assert!(
            kinds.contains(&(Motif::BackRank, Role::Missed)),
            "{kinds:?}"
        );
    }

    #[test]
    fn a_forced_mate_further_away_is_tagged_from_the_engines_own_words() {
        // The position has no mate in one, but the engine says mate in 3 before and the player let it go.
        let moves = vec![mv("e2e4"), mv("e7e5")];
        let evals = vec![
            ev(MATE_VALUE - 3, Some("d2d4")),
            ev(100, Some("g1f3")),
            ev(100, None),
        ];
        let c = classify(START_FEN, &moves, &evals, (Some("w"), Some("b"))).unwrap();
        let t = &c.findings[0].tags[0];
        assert_eq!((t.motif, t.role), (Motif::Mate, Role::Missed));
        assert!(t.basis[0].contains("mate in 3"), "{t:?}");
    }

    #[test]
    fn a_piece_left_hanging_and_taken_is_tagged_allowed() {
        // 3.Nxe5?? Nxe5: a knight for a pawn. The engine's reply takes the knight.
        let fen = "r1bqkbnr/pppp1ppp/2n5/4p3/4P3/5N2/PPPP1PPP/RNBQKB1R w KQkq - 2 3";
        let moves = vec![mv("f3e5")];
        let evals = vec![ev(30, Some("f1b5")), ev(-250, Some("c6e5"))];
        let c = classify(fen, &moves, &evals, (Some("w"), Some("b"))).unwrap();
        let t = c.findings[0]
            .tags
            .iter()
            .find(|t| t.motif == Motif::Hanging)
            .expect("hanging");
        assert_eq!((t.role, t.shown_by.as_str()), (Role::Allowed, "Nxe5"));
    }

    #[test]
    fn a_mismatch_between_moves_and_evaluations_is_refused() {
        assert!(
            classify(
                START_FEN,
                &[mv("e2e4")],
                &[ev(0, None)],
                (Some("a"), Some("b"))
            )
            .is_err()
        );
    }

    #[test]
    fn features_count_castling_queen_moves_and_development() {
        // 1.e4 e5 2.Nf3 Nc6 3.Bc4 Bc5 4.O-O Nf6 5.Qe2 O-O: both castled; White's queen moved once.
        let moves: Vec<SourceMove> = [
            "e2e4", "e7e5", "g1f3", "b8c6", "f1c4", "f8c5", "e1g1", "g8f6", "d1e2", "e8g8",
        ]
        .into_iter()
        .map(mv)
        .collect();
        let evals: Vec<PlyEval> = (0..=moves.len()).map(|_| ev(0, None)).collect();
        let f = classify(START_FEN, &moves, &evals, (Some("a"), Some("b")))
            .unwrap()
            .features
            .unwrap();
        assert_eq!(f.white.castled_on_move, Some(4));
        assert_eq!(f.black.castled_on_move, Some(5));
        assert_eq!(f.white.queen_moves_first_10, 1);
        assert_eq!(f.black.queen_moves_first_10, 0);
        assert_eq!(
            f.white.minors_developed_by_10, None,
            "only five moves were played"
        );
    }

    #[test]
    fn a_game_not_from_the_standard_start_has_no_opening_features() {
        let moves = vec![mv("e1d1")];
        let evals = vec![ev(0, None), ev(0, None)];
        let c = classify(
            "4k3/8/8/8/8/8/8/4K3 w - - 0 1",
            &moves,
            &evals,
            (Some("a"), Some("b")),
        )
        .unwrap();
        assert!(c.features.is_none());
    }

    #[test]
    fn pawn_islands_count_groups_of_neighbouring_files() {
        let p = Position::from_fen("4k3/8/8/8/8/8/P1P1PP1P/4K3 w - - 0 1").unwrap();
        assert_eq!(pawn_islands(&p, Color::White), 4, "a, c, e-f, h");
        assert_eq!(pawn_islands(&p, Color::Black), 0);
    }
}
