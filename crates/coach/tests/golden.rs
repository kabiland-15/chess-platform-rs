//! The motif rules against positions whose answer was worked out by hand, with the precision and recall of each rule.
//!
//! **What this is, and is not.** These cases pin the *definitions* in `coach::motifs`: each is either a clear instance of a
//! motif or a near miss that must not be labelled, and the expected labels are exact (an extra label counts against the
//! rule). So a change to a rule that moves a label shows up here. It is NOT a measurement of how well the rules agree with
//! people or with other tools: the cases were written by the author of the rules. That measurement needs outside data, and
//! [`lichess_puzzles`] is the harness for it, to be run on the Lichess puzzle database when it has been downloaded.

use std::collections::BTreeMap;

use chess_core::Position;
use coach::motifs::{Motif, of_move};

struct Case {
    name: &'static str,
    fen: &'static str,
    uci: &'static str,
    expect: &'static [Motif],
}

use Motif::*;

const CASES: &[Case] = &[
    Case {
        name: "knight forks king and queen",
        fen: "q3k3/8/8/3N4/8/8/8/4K3 w - - 0 1",
        uci: "d5c7",
        expect: &[Fork],
    },
    Case {
        name: "pawn forks rook and knight",
        fen: "4k3/8/8/8/3r1n2/8/4P3/4K3 w - - 0 1",
        uci: "e2e3",
        expect: &[Fork],
    },
    Case {
        name: "the forking knight can be taken",
        fen: "q2bk3/8/8/3N4/8/8/8/4K3 w - - 0 1",
        uci: "d5c7",
        expect: &[],
    },
    Case {
        name: "a knight attacking two pawns",
        fen: "4k3/8/8/4N3/1p3p2/8/8/4K3 w - - 0 1",
        uci: "e5d3",
        expect: &[],
    },
    Case {
        name: "bishop pins knight to king",
        fen: "4k3/8/2n5/8/8/8/8/4KB2 w - - 0 1",
        uci: "f1b5",
        expect: &[Pin],
    },
    Case {
        name: "bishop pins knight to queen",
        fen: "4k3/3q4/2n5/8/8/8/8/4KB2 w - - 0 1",
        uci: "f1b5",
        expect: &[Pin],
    },
    Case {
        name: "the pin was already there",
        fen: "4k3/8/2n5/1B6/8/8/8/4K3 w - - 0 1",
        uci: "b5a4",
        expect: &[],
    },
    Case {
        name: "rook checks through the queen",
        fen: "8/8/8/1q2k3/8/8/8/4K2R w - - 0 1",
        uci: "h1h5",
        expect: &[Skewer],
    },
    Case {
        name: "knight steps aside, rook hits queen",
        fen: "3qk3/8/8/8/3N4/8/8/3RK3 w - - 0 1",
        uci: "d4f5",
        expect: &[Discovered],
    },
    Case {
        name: "knight steps aside, discovered check",
        fen: "4k3/8/8/8/4N3/8/8/4RK2 w - - 0 1",
        uci: "e4c5",
        expect: &[Discovered],
    },
    Case {
        name: "rook takes an undefended knight",
        fen: "4k3/8/8/8/3n4/8/8/3RK3 w - - 0 1",
        uci: "d1d4",
        expect: &[Hanging],
    },
    Case {
        name: "pawn takes an undefended pawn",
        fen: "4k3/8/8/3p4/4P3/8/8/4K3 w - - 0 1",
        uci: "e4d5",
        expect: &[Hanging],
    },
    Case {
        name: "pawn takes a defended knight",
        fen: "4k3/8/4p3/3n4/4P3/8/8/4K3 w - - 0 1",
        uci: "e4d5",
        expect: &[Hanging],
    },
    Case {
        name: "rook takes a pawn a pawn defends",
        fen: "4k3/8/2p5/3p4/8/8/8/3RK3 w - - 0 1",
        uci: "d1d5",
        expect: &[],
    },
    Case {
        name: "rook takes a knight a pawn defends",
        fen: "4k3/8/4p3/3n4/8/8/8/3RK3 w - - 0 1",
        uci: "d1d5",
        expect: &[],
    },
    Case {
        name: "back-rank mate",
        fen: "6k1/5ppp/8/8/8/8/8/R3K3 w - - 0 1",
        uci: "a1a8",
        expect: &[Mate, BackRank],
    },
    Case {
        name: "a check on the back rank that is not mate",
        fen: "6k1/8/8/8/8/8/8/R3K3 w - - 0 1",
        uci: "a1a8",
        expect: &[],
    },
    Case {
        name: "scholar's mate",
        fen: "r1bqkb1r/pppp1ppp/2n2n2/4p2Q/2B1P3/8/PPPP1PPP/RNB1K1NR w KQkq - 4 4",
        uci: "h5f7",
        expect: &[Mate],
    },
    // Found by reading the Lichess false positives (see docs/coaching-architecture.md, 13): each was labelled wrongly before.
    Case {
        name: "a mating queen also attacks a bishop: only the mate counts",
        fen: "rn2kb1r/pQ2pppp/2p2n2/8/3q2b1/8/PPP2PPP/RNB1KBNR b KQkq - 0 7",
        uci: "d4d1",
        expect: &[Mate],
    },
    Case {
        name: "a rook facing a pawn with the queen behind it is no pin",
        fen: "3q2k1/3p4/8/8/8/8/8/R5K1 w - - 0 1",
        uci: "a1d1",
        expect: &[],
    },
    Case {
        name: "a queen that can be swapped off is not forking",
        fen: "8/6pk/7p/2pq4/3p4/5PP1/P3QK1P/8 w - - 2 41",
        uci: "e2e4",
        expect: &[],
    },
    Case {
        name: "a check with only a pawn behind the king is no skewer",
        fen: "8/8/8/4k2p/8/8/8/R3K3 w - - 0 1",
        uci: "a1a5",
        expect: &[],
    },
    Case {
        name: "a quiet opening move",
        fen: "rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1",
        uci: "e2e4",
        expect: &[],
    },
];

#[derive(Default)]
struct Tally {
    tp: u32,
    fp: u32,
    fn_: u32,
}

impl Tally {
    fn precision(&self) -> Option<f64> {
        (self.tp + self.fp > 0).then(|| f64::from(self.tp) / f64::from(self.tp + self.fp))
    }
    fn recall(&self) -> Option<f64> {
        (self.tp + self.fn_ > 0).then(|| f64::from(self.tp) / f64::from(self.tp + self.fn_))
    }
}

fn show(v: Option<f64>) -> String {
    v.map_or("n/a".into(), |x| format!("{:.0}%", x * 100.0))
}

#[test]
fn every_rule_gives_exactly_the_labels_of_the_hand_made_cases() {
    let mut table: BTreeMap<Motif, Tally> = Motif::ALL
        .into_iter()
        .map(|m| (m, Tally::default()))
        .collect();
    let mut wrong = Vec::new();
    for case in CASES {
        let position =
            Position::from_fen(case.fen).unwrap_or_else(|e| panic!("{}: {e}", case.name));
        let got: Vec<Motif> = of_move(&position, case.uci)
            .unwrap_or_else(|e| panic!("{}: {e}", case.name))
            .iter()
            .map(|h| h.motif)
            .collect();
        for m in Motif::ALL {
            let (want, have) = (case.expect.contains(&m), got.contains(&m));
            let t = table.get_mut(&m).unwrap();
            match (want, have) {
                (true, true) => t.tp += 1,
                (false, true) => {
                    t.fp += 1;
                    wrong.push(format!("{}: unexpected {m:?}", case.name));
                }
                (true, false) => {
                    t.fn_ += 1;
                    wrong.push(format!("{}: missing {m:?}", case.name));
                }
                (false, false) => {}
            }
        }
    }
    eprintln!(
        "{:<22} {:>3} {:>3} {:>3}  precision  recall",
        "motif", "tp", "fp", "fn"
    );
    for (m, t) in &table {
        eprintln!(
            "{:<22} {:>3} {:>3} {:>3}  {:>9}  {:>6}",
            m.key(),
            t.tp,
            t.fp,
            t.fn_,
            show(t.precision()),
            show(t.recall())
        );
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
    for m in Motif::ALL {
        let t = &table[&m];
        assert!(
            t.tp > 0,
            "{m:?} has no positive case, so nothing here would notice it breaking"
        );
    }
}

/// The measurement against outside data. Set `COACH_PUZZLE_CSV` to the Lichess puzzle export (`lichess_db_puzzle.csv`:
/// `PuzzleId,FEN,Moves,Rating,RatingDeviation,Popularity,NbPlays,Themes,GameUrl,OpeningTags`; its licence must be checked
/// before it is kept in this repository) and run:
///
/// ```text
/// COACH_PUZZLE_CSV=/path/lichess_db_puzzle.csv cargo test -p coach --test golden lichess_puzzles -- --ignored --nocapture
/// ```
///
/// In that file the first move belongs to the opponent, and the second is the solver's first move of the solution. The rule is
/// run on that move and compared with the puzzle's theme tags. Read the result with care: a theme describes the whole
/// solution, not the first move, so *recall is understated* (a fork two moves later is not seen), and a rule firing where the
/// theme is absent may be right and untagged. Precision on the first move, and mate-in-one recall, are the figures to trust.
#[test]
#[ignore = "needs the Lichess puzzle database: set COACH_PUZZLE_CSV"]
fn lichess_puzzles() {
    let Ok(path) = std::env::var("COACH_PUZZLE_CSV") else {
        eprintln!("COACH_PUZZLE_CSV is not set: nothing to measure");
        return;
    };
    let limit: usize = std::env::var("COACH_PUZZLE_LIMIT")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(50_000);
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("cannot read {path}: {e}"));
    let theme_of = |m: Motif| -> &'static [&'static str] {
        match m {
            Motif::Fork => &["fork"],
            Motif::Pin => &["pin"],
            Motif::Skewer => &["skewer"],
            Motif::Discovered => &["discoveredAttack"],
            Motif::Hanging => &["hangingPiece"],
            Motif::BackRank => &["backRankMate"],
            Motif::Mate => &["mateIn1"],
        }
    };
    let mut table: BTreeMap<Motif, Tally> = Motif::ALL
        .into_iter()
        .map(|m| (m, Tally::default()))
        .collect();
    let mut used = 0;
    let mut shown = 0;
    // The same measurement counting only hits at least this strong: does a higher score mean more agreement?
    const BANDS: [u8; 3] = [70, 80, 90];
    let mut banded: BTreeMap<(Motif, u8), Tally> = BTreeMap::new();
    for line in text.lines().skip(1).take(limit) {
        let f: Vec<&str> = line.split(',').collect();
        if f.len() < 8 {
            continue;
        }
        let (fen, moves, themes) = (f[1], f[2], f[7]);
        let mut it = moves.split(' ');
        let (Some(first), Some(solution)) = (it.next(), it.next()) else {
            continue;
        };
        let Ok(start) = Position::from_fen(fen) else {
            continue;
        };
        let Ok(p) = start.play(first) else { continue };
        let Ok(hits) = of_move(&p.after, solution) else {
            continue;
        };
        used += 1;
        let tags: Vec<&str> = themes.split(' ').collect();
        for m in Motif::ALL {
            let want = theme_of(m).iter().any(|t| tags.contains(t));
            let have = hits.iter().any(|h| h.motif == m);
            // COACH_SHOW=pin (or fn=false-negatives with COACH_SHOW_MISSED): print the first few disagreements, to read them.
            if std::env::var("COACH_SHOW").is_ok_and(|k| k == m.key())
                && shown < 25
                && have
                && !want
            {
                shown += 1;
                let basis = hits
                    .iter()
                    .find(|h| h.motif == m)
                    .map(|h| h.basis.join("; "))
                    .unwrap_or_default();
                eprintln!(
                    "FP {} | after {first}: {} | plays {solution} | themes: {themes} | {basis}",
                    f[0],
                    p.after.fen()
                );
            }
            let t = table.get_mut(&m).unwrap();
            match (want, have) {
                (true, true) => t.tp += 1,
                (false, true) => t.fp += 1,
                (true, false) => t.fn_ += 1,
                _ => {}
            }
            for band in BANDS {
                let strong = hits.iter().any(|h| h.motif == m && h.score >= band);
                let t = banded.entry((m, band)).or_default();
                match (want, strong) {
                    (true, true) => t.tp += 1,
                    (false, true) => t.fp += 1,
                    (true, false) => t.fn_ += 1,
                    _ => {}
                }
            }
        }
    }
    eprintln!("{used} puzzles");
    eprintln!(
        "{:<22} {:>6} {:>6} {:>6}  precision  recall",
        "motif", "tp", "fp", "fn"
    );
    for (m, t) in &table {
        eprintln!(
            "{:<22} {:>6} {:>6} {:>6}  {:>9}  {:>6}",
            m.key(),
            t.tp,
            t.fp,
            t.fn_,
            show(t.precision()),
            show(t.recall())
        );
    }
    eprintln!("\nonly hits scoring at least:");
    for m in Motif::ALL {
        let row: Vec<String> = BANDS
            .iter()
            .map(|b| {
                let t = &banded[&(m, *b)];
                format!(
                    "{b}+ precision {:>4} ({} hits)",
                    show(t.precision()),
                    t.tp + t.fp
                )
            })
            .collect();
        eprintln!("{:<22} {}", m.key(), row.join("   "));
    }
    if let Ok(min) = std::env::var("COACH_MIN_PRECISION")
        .and_then(|v| v.parse::<f64>().map_err(|_| std::env::VarError::NotPresent))
    {
        for (m, t) in &table {
            if let Some(p) = t.precision() {
                assert!(p >= min, "{m:?} precision {p:.2} is below {min}");
            }
        }
    }
}
