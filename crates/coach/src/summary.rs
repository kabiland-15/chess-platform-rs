//! What a game's evaluations say about how each side played.
//!
//! Everything here is arithmetic on the stored evaluations, so it can be rerun at any time and always gives the same answer.

use chess_core::Color;
use chess_core::score::{GOOD_BELOW, INACCURACY_BELOW, MISTAKE_BELOW};
use serde::{Deserialize, Serialize};

use crate::analysis::{AnalyseError, PlyEval, positions};
use crate::ports::SourceMove;
use crate::winprob::{move_accuracy, win_percent};

/// A think longer than this is taken to be the player leaving the board, and is counted apart, not averaged in.
pub const AWAY_MS: u32 = 600_000;
/// The first this many half moves are the opening (unless the pieces are already off the board).
const OPENING_PLIES: usize = 20;
/// Both sides' knights, bishops, rooks and queens together are worth at most this much in an endgame (a full set is 62).
const ENDGAME_MATERIAL: u32 = 24;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Phase {
    Opening,
    Middlegame,
    Endgame,
}

impl Phase {
    pub const ALL: [Phase; 3] = [Phase::Opening, Phase::Middlegame, Phase::Endgame];

    /// Permanent, stored.
    pub fn code(self) -> u8 {
        match self {
            Phase::Opening => 1,
            Phase::Middlegame => 2,
            Phase::Endgame => 3,
        }
    }

    pub fn from_code(code: u8) -> Option<Phase> {
        Phase::ALL.into_iter().find(|p| p.code() == code)
    }

    pub fn key(self) -> &'static str {
        match self {
            Phase::Opening => "OPENING",
            Phase::Middlegame => "MIDDLEGAME",
            Phase::Endgame => "ENDGAME",
        }
    }
}

/// The phase of the game at a position, from the move number and the material still on the board. A deliberately plain
/// rule, stated here so nobody has to guess how it was decided.
pub fn phase_of(fen: &str, ply: usize) -> Phase {
    let board = fen.split(' ').next().unwrap_or("");
    let material: u32 = board
        .chars()
        .map(|c| match c.to_ascii_lowercase() {
            'n' | 'b' => 3,
            'r' => 5,
            'q' => 9,
            _ => 0,
        })
        .sum();
    if material <= ENDGAME_MATERIAL {
        Phase::Endgame
    } else if ply < OPENING_PLIES {
        Phase::Opening
    } else {
        Phase::Middlegame
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PhaseStat {
    pub moves: u32,
    /// Average win probability given away per move, in percentage points.
    #[serde(rename = "avgWinLoss", skip_serializing_if = "Option::is_none")]
    pub avg_win_loss: Option<f64>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SideSummary {
    pub moves: u32,
    /// Moves graded by the same thresholds as the board's own analysis (50, 100 and 200 centipawns given away).
    pub inaccuracies: u32,
    pub mistakes: u32,
    pub blunders: u32,
    /// Average win probability given away per move, in percentage points.
    #[serde(rename = "avgWinLoss", skip_serializing_if = "Option::is_none")]
    pub avg_win_loss: Option<f64>,
    /// 0 to 100, the average of a per-move score that falls as more win probability is given away. Not comparable with
    /// the figures other sites publish.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub accuracy: Option<f64>,
    pub opening: PhaseStat,
    pub middlegame: PhaseStat,
    pub endgame: PhaseStat,
    /// Moves whose thinking time was measured (and was not an absence).
    #[serde(rename = "timedMoves")]
    pub timed_moves: u32,
    #[serde(rename = "avgThinkMs", skip_serializing_if = "Option::is_none")]
    pub avg_think_ms: Option<u32>,
    /// Moves after a pause so long the player had clearly left the board.
    #[serde(rename = "awayMoves")]
    pub away_moves: u32,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct GameSummary {
    pub white: SideSummary,
    pub black: SideSummary,
}

#[derive(Default)]
struct Tally {
    losses: Vec<f64>,
    accuracies: Vec<f64>,
    phase: [(u32, f64); 3],
    think_total: u64,
    summary: SideSummary,
}

fn round2(x: f64) -> f64 {
    (x * 100.0).round() / 100.0
}

/// Summarises a game. `evals` has one entry per position (`moves.len() + 1`).
pub fn summarise(
    start_fen: &str,
    moves: &[SourceMove],
    evals: &[PlyEval],
) -> Result<GameSummary, AnalyseError> {
    if evals.len() != moves.len() + 1 {
        return Err(AnalyseError::Unreadable(format!(
            "{} evaluations for {} moves",
            evals.len(),
            moves.len()
        )));
    }
    let all = positions(start_fen, moves)?;
    let mut white = Tally::default();
    let mut black = Tally::default();
    for (i, m) in moves.iter().enumerate() {
        let mover = all[i].turn();
        let tally = if mover == Color::White {
            &mut white
        } else {
            &mut black
        };
        let sign = if mover == Color::White { 1 } else { -1 };
        let before = sign * evals[i].value;
        let after = sign * evals[i + 1].value;

        // The engine's first choice gave nothing away by definition (the later search sees a little deeper, and must not
        // turn that into a fake loss).
        let (cp_loss, win_loss) = if evals[i].best.as_deref() == Some(m.uci.as_str()) {
            (0, 0.0)
        } else {
            (
                (before - after).max(0),
                (win_percent(before) - win_percent(after)).max(0.0),
            )
        };

        tally.summary.moves += 1;
        if cp_loss >= MISTAKE_BELOW {
            tally.summary.blunders += 1;
        } else if cp_loss >= INACCURACY_BELOW {
            tally.summary.mistakes += 1;
        } else if cp_loss >= GOOD_BELOW {
            tally.summary.inaccuracies += 1;
        }
        tally.losses.push(win_loss);
        tally.accuracies.push(move_accuracy(win_loss));
        let slot = match phase_of(&all[i].fen(), i) {
            Phase::Opening => 0,
            Phase::Middlegame => 1,
            Phase::Endgame => 2,
        };
        tally.phase[slot].0 += 1;
        tally.phase[slot].1 += win_loss;
        match m.think_ms {
            Some(t) if t > AWAY_MS => tally.summary.away_moves += 1,
            Some(t) => {
                tally.summary.timed_moves += 1;
                tally.think_total += u64::from(t);
            }
            None => {}
        }
    }
    Ok(GameSummary {
        white: finish(white),
        black: finish(black),
    })
}

fn finish(mut t: Tally) -> SideSummary {
    let mean = |v: &[f64]| (!v.is_empty()).then(|| round2(v.iter().sum::<f64>() / v.len() as f64));
    t.summary.avg_win_loss = mean(&t.losses);
    t.summary.accuracy = mean(&t.accuracies);
    let stat = |(n, sum): (u32, f64)| PhaseStat {
        moves: n,
        avg_win_loss: (n > 0).then(|| round2(sum / f64::from(n))),
    };
    t.summary.opening = stat(t.phase[0]);
    t.summary.middlegame = stat(t.phase[1]);
    t.summary.endgame = stat(t.phase[2]);
    if t.summary.timed_moves > 0 {
        t.summary.avg_think_ms = Some((t.think_total / u64::from(t.summary.timed_moves)) as u32);
    }
    t.summary
}

#[cfg(test)]
mod tests {
    use super::*;
    use chess_core::START_FEN;

    fn mv(u: &str, think: Option<u32>) -> SourceMove {
        SourceMove {
            uci: u.into(),
            think_ms: think,
        }
    }

    fn ev(value: i32, best: Option<&str>) -> PlyEval {
        PlyEval {
            value,
            best: best.map(String::from),
            depth: 12,
        }
    }

    #[test]
    fn a_game_of_best_moves_gives_nothing_away() {
        let moves = [mv("e2e4", None), mv("e7e5", None)];
        let evals = [
            ev(30, Some("e2e4")),
            ev(-20, Some("e7e5")),
            ev(40, Some("g1f3")),
        ];
        let s = summarise(START_FEN, &moves, &evals).unwrap();
        assert_eq!(s.white.moves, 1);
        assert_eq!(s.black.moves, 1);
        assert_eq!(s.white.avg_win_loss, Some(0.0));
        assert_eq!(s.black.avg_win_loss, Some(0.0));
        assert!(s.white.accuracy.unwrap() > 99.0);
        assert_eq!((s.white.blunders, s.black.blunders), (0, 0));
    }

    #[test]
    fn a_blunder_is_charged_to_the_side_that_made_it() {
        // White was +50; after e4 White is -400. That is White's blunder.
        let moves = [mv("e2e4", None), mv("e7e5", None)];
        let evals = [ev(50, Some("d2d4")), ev(-400, Some("e7e5")), ev(-390, None)];
        let s = summarise(START_FEN, &moves, &evals).unwrap();
        assert_eq!(s.white.blunders, 1);
        assert_eq!(s.black.blunders, 0);
        assert!(s.white.avg_win_loss.unwrap() > 30.0);
        assert!(s.white.accuracy.unwrap() < 30.0);
        assert_eq!(
            s.black.avg_win_loss,
            Some(0.0),
            "Black played the engine's move"
        );
    }

    #[test]
    fn a_blunder_by_black_is_read_from_blacks_side() {
        // Values are from White's side: Black's e5 takes the position from -20 to +450 for White.
        let moves = [mv("e2e4", None), mv("e7e5", None)];
        let evals = [ev(30, Some("e2e4")), ev(-20, Some("c7c5")), ev(450, None)];
        let s = summarise(START_FEN, &moves, &evals).unwrap();
        assert_eq!(s.black.blunders, 1);
        assert_eq!(s.white.blunders, 0);
    }

    #[test]
    fn grades_follow_the_boards_thresholds() {
        let moves = [
            mv("e2e4", None),
            mv("e7e5", None),
            mv("g1f3", None),
            mv("b8c6", None),
            mv("f1c4", None),
            mv("g8f6", None),
        ];
        // White's three moves lose 60 (inaccuracy), 150 (mistake) and 250 (blunder) in turn; Black stands still.
        let evals: Vec<PlyEval> = [100, 40, 40, -110, -110, -360, -360]
            .iter()
            .map(|v| ev(*v, None))
            .collect();
        let s = summarise(START_FEN, &moves, &evals).unwrap();
        assert_eq!(
            (s.white.inaccuracies, s.white.mistakes, s.white.blunders),
            (1, 1, 1)
        );
    }

    #[test]
    fn evaluation_count_must_match_the_moves() {
        let moves = [mv("e2e4", None)];
        assert!(summarise(START_FEN, &moves, &[ev(0, None)]).is_err());
    }

    #[test]
    fn a_missed_forced_mate_is_a_blunder() {
        use chess_core::score::MATE_VALUE;
        let moves = [mv("e2e4", None)];
        let evals = [ev(MATE_VALUE - 3, Some("d1h5")), ev(-100, None)];
        let s = summarise(START_FEN, &moves, &evals).unwrap();
        assert_eq!(s.white.blunders, 1);
        assert!(s.white.avg_win_loss.unwrap() > 40.0);
    }

    #[test]
    fn thinking_time_is_averaged_but_absences_are_counted_apart() {
        let moves = [
            mv("e2e4", Some(2_000)),
            mv("e7e5", None),
            mv("g1f3", Some(4_000)),
            mv("b8c6", None),
            mv("f1c4", Some(AWAY_MS + 1)),
        ];
        let evals = vec![ev(0, None); 6];
        let s = summarise(START_FEN, &moves, &evals).unwrap();
        assert_eq!(s.white.timed_moves, 2);
        assert_eq!(s.white.avg_think_ms, Some(3_000));
        assert_eq!(s.white.away_moves, 1);
        assert_eq!(s.black.timed_moves, 0);
        assert_eq!(s.black.avg_think_ms, None);
    }

    #[test]
    fn the_phase_follows_material_and_move_number() {
        assert_eq!(phase_of(START_FEN, 0), Phase::Opening);
        assert_eq!(phase_of(START_FEN, 30), Phase::Middlegame);
        assert_eq!(
            phase_of("8/5k2/8/8/8/8/5K2/R6R w - - 0 40", 79),
            Phase::Endgame
        );
        assert_eq!(
            phase_of("8/5k2/8/8/8/8/5K2/R6R w - - 0 1", 0),
            Phase::Endgame,
            "few pieces: an endgame at any move number"
        );
    }

    #[test]
    fn it_serialises_under_the_names_the_api_uses() {
        let s = SideSummary {
            moves: 2,
            avg_win_loss: Some(1.5),
            ..Default::default()
        };
        let json = serde_json::to_value(&s).unwrap();
        assert_eq!(json["avgWinLoss"], 1.5);
        assert!(json.get("accuracy").is_none());
        let back: SideSummary = serde_json::from_value(json).unwrap();
        assert_eq!(back, s);
    }
}
