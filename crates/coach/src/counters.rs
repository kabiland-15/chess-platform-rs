//! How often a chance came up, and how often it was missed: the numbers every weakness statistic is built from.
//!
//! For each person in a game, each **category** gets two counts, kept apart by who the opponent was and the phase of the game:
//!
//! * **opportunities**: moves where the category was relevant. The rule for that never looks at what the person played, so a
//!   person cannot lower their own denominator by failing.
//! * **failures**: of those, the moves that cost enough to be a finding (see [`crate::classify::finding_loss`]).
//!
//! Stored per game, so a person's statistics are recomputed by adding rows. Nothing is ever incremented in place, which makes a
//! retried or doubled job harmless.
//!
//! | Category | An opportunity is a move where | It failed when |
//! |---|---|---|
//! | `MISSED_<motif>` | the engine's best move had that motif (rule score at least [`MIN_TAG_SCORE`]) | the move played was a finding |
//! | `ALLOWED_<motif>` | any move was made | the move was a finding and the engine's reply had that motif |
//! | `CONVERT_ADVANTAGE` | the person stood at least 3 pawns better | the move was a finding |
//! | `HOLD_DEFENCE` | the person stood at least 3 pawns worse | the move was a finding |
//! | `ACCURACY` | any move was made | the move was a finding |
//!
//! `ALLOWED_<motif>` counts every move as an opportunity, so its rate is small by nature (a rate per move, not per chance). It is
//! compared with other people on the same footing, never with the `MISSED_` rates.

use chess_core::Color;

use crate::analysis::{AnalyseError, PlyEval, positions};
use crate::classify::{MATE_FLOOR, MIN_TAG_SCORE, finding_loss};
use crate::motifs::{self, Motif};
use crate::ports::{Opponent, SourceMove};
use crate::summary::{Phase, phase_of};

/// Standing this many centipawns better, or worse, makes a move an opportunity to convert, or to hold.
pub const CLEAR_ADVANTAGE: i32 = 300;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Category {
    Missed(Motif),
    Allowed(Motif),
    ConvertAdvantage,
    HoldDefence,
    Accuracy,
}

impl Category {
    /// Every category, in the order they are listed.
    pub fn all() -> Vec<Category> {
        let mut all = vec![Category::Accuracy];
        all.extend(Motif::ALL.into_iter().map(Category::Missed));
        all.extend(Motif::ALL.into_iter().map(Category::Allowed));
        all.push(Category::ConvertAdvantage);
        all.push(Category::HoldDefence);
        all
    }

    /// Permanent, stored.
    pub fn code(self) -> u16 {
        match self {
            Category::Accuracy => 1,
            Category::ConvertAdvantage => 2,
            Category::HoldDefence => 3,
            Category::Missed(m) => 100 + m.code(),
            Category::Allowed(m) => 200 + m.code(),
        }
    }

    pub fn from_code(code: u16) -> Option<Category> {
        Category::all().into_iter().find(|c| c.code() == code)
    }

    pub fn key(self) -> String {
        match self {
            Category::Accuracy => "ACCURACY".into(),
            Category::ConvertAdvantage => "CONVERT_ADVANTAGE".into(),
            Category::HoldDefence => "HOLD_DEFENCE".into(),
            Category::Missed(m) => format!("MISSED_{}", m.key().to_ascii_uppercase()),
            Category::Allowed(m) => format!("ALLOWED_{}", m.key().to_ascii_uppercase()),
        }
    }

    pub fn from_key(key: &str) -> Option<Category> {
        let key = key.to_ascii_uppercase();
        Category::all().into_iter().find(|c| c.key() == key)
    }

    pub fn title(self) -> String {
        match self {
            Category::Accuracy => "Accuracy in general".into(),
            Category::ConvertAdvantage => "Converting a winning position".into(),
            Category::HoldDefence => "Defending a worse position".into(),
            Category::Missed(m) => format!("Finding: {}", m.title().to_lowercase()),
            Category::Allowed(m) => format!("Allowing: {}", m.title().to_lowercase()),
        }
    }

    /// What an opportunity and a failure are, in words.
    pub fn definition(self) -> String {
        match self {
            Category::Accuracy => {
                "Every move you made. A failure is a move that lost at least 50 centipawns and 2 points of winning chances.".into()
            }
            Category::ConvertAdvantage => {
                "Moves made while the engine had you at least 3 pawns ahead. A failure is a move that gave away at least 50 centipawns and 2 points of winning chances.".into()
            }
            Category::HoldDefence => {
                "Moves made while the engine had you at least 3 pawns behind. A failure is a move that gave away at least 50 centipawns and 2 points of winning chances.".into()
            }
            Category::Missed(m) => format!(
                "Positions where the engine's best move was a {} ({}). A failure is playing something that lost at least 50 centipawns and 2 points of winning chances instead.",
                m.key().replace('_', " "),
                m.definition().trim_end_matches('.')
            ),
            Category::Allowed(m) => format!(
                "Every move you made. A failure is a move that lost at least 50 centipawns and 2 points of winning chances and let the engine answer with a {}. A rate per move, not per chance.",
                m.key().replace('_', " ")
            ),
        }
    }
}

/// One person's counts for one game, one category, one opponent type and one phase.
#[derive(Debug, Clone, PartialEq)]
pub struct Counter {
    pub subject: String,
    pub category: Category,
    pub opponent: Opponent,
    pub phase: Phase,
    pub opportunities: u32,
    pub failures: u32,
    /// Percentage points of winning chances given away by the failures.
    pub loss_sum: f64,
}

/// Counts a game for the sides that have a person behind them. Findings are never read, only the evaluations and the moves,
/// through the same loss rule, so the counters and the findings cannot disagree.
pub fn count(
    start_fen: &str,
    moves: &[SourceMove],
    evals: &[PlyEval],
    subjects: (Option<&str>, Option<&str>),
    opponent: Opponent,
) -> Result<Vec<Counter>, AnalyseError> {
    if evals.len() != moves.len() + 1 {
        return Err(AnalyseError::Unreadable(format!(
            "{} evaluations for {} moves",
            evals.len(),
            moves.len()
        )));
    }
    let all = positions(start_fen, moves)?;
    let mut out: Vec<Counter> = Vec::new();
    let mut bump = |subject: &str, category: Category, phase: Phase, failed: Option<f64>| {
        let slot = out
            .iter()
            .position(|c| c.subject == subject && c.category == category && c.phase == phase);
        let slot = slot.unwrap_or_else(|| {
            out.push(Counter {
                subject: subject.to_string(),
                category,
                opponent,
                phase,
                opportunities: 0,
                failures: 0,
                loss_sum: 0.0,
            });
            out.len() - 1
        });
        out[slot].opportunities += 1;
        if let Some(loss) = failed {
            out[slot].failures += 1;
            out[slot].loss_sum += loss;
        }
    };
    for (i, m) in moves.iter().enumerate() {
        let mover = all[i].turn();
        let Some(subject) = (if mover == Color::White {
            subjects.0
        } else {
            subjects.1
        }) else {
            continue;
        };
        let sign = if mover == Color::White { 1 } else { -1 };
        let (before, after) = (sign * evals[i].value, sign * evals[i + 1].value);
        let played_best = evals[i].best.as_deref() == Some(m.uci.as_str());
        let loss = if played_best {
            None
        } else {
            finding_loss(before, after)
        };
        let failed = loss.map(|(_, win)| win);
        let phase = phase_of(&all[i].fen(), i);

        bump(subject, Category::Accuracy, phase, failed);
        if before >= CLEAR_ADVANTAGE {
            bump(subject, Category::ConvertAdvantage, phase, failed);
        }
        if before <= -CLEAR_ADVANTAGE {
            bump(subject, Category::HoldDefence, phase, failed);
        }
        // Chances: what the engine's own move would have been.
        if let Some(best) = evals[i].best.as_deref() {
            for motif in motifs_of(&all[i], best, before >= MATE_FLOOR) {
                bump(subject, Category::Missed(motif), phase, failed);
            }
        }
        // Every move is a chance to allow something; only a costly move that the engine punishes with the motif counts.
        bump_allowed(
            subject,
            phase,
            failed,
            loss.is_some()
                .then(|| evals[i + 1].best.as_deref())
                .flatten()
                .map(|reply| motifs_of_reply(&all[i + 1], reply, before, after))
                .unwrap_or_default(),
            &mut bump,
        );
    }
    Ok(out)
}

/// `Allowed` is every move an opportunity, so each category gets the opportunity and only the punished ones the failure.
fn bump_allowed(
    subject: &str,
    phase: Phase,
    failed: Option<f64>,
    punished: Vec<Motif>,
    bump: &mut impl FnMut(&str, Category, Phase, Option<f64>),
) {
    for motif in Motif::ALL {
        let hit = punished.contains(&motif);
        bump(
            subject,
            Category::Allowed(motif),
            phase,
            if hit { failed } else { None },
        );
    }
}

/// The motifs the move has with enough evidence to count. `mate_announced` adds a mate the engine saw but the move itself is
/// not, such as a forced mate in three.
fn motifs_of(position: &chess_core::Position, uci: &str, mate_announced: bool) -> Vec<Motif> {
    let mut found: Vec<Motif> = motifs::of_move(position, uci)
        .unwrap_or_default()
        .into_iter()
        .filter(|h| h.score >= MIN_TAG_SCORE)
        .map(|h| h.motif)
        .collect();
    if mate_announced && !found.contains(&Motif::Mate) {
        found.push(Motif::Mate);
    }
    found.sort();
    found.dedup();
    found
}

/// The motifs of the engine's reply, which the move before it allowed. Includes a mate the engine announced.
fn motifs_of_reply(
    position: &chess_core::Position,
    uci: &str,
    before: i32,
    after: i32,
) -> Vec<Motif> {
    let announced = after <= -MATE_FLOOR && before > -MATE_FLOOR;
    motifs_of(position, uci, announced)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chess_core::score::MATE_VALUE;

    fn mv(u: &str) -> SourceMove {
        SourceMove {
            uci: u.into(),
            think_ms: None,
        }
    }

    fn ev(value: i32, best: Option<&str>) -> PlyEval {
        PlyEval {
            value,
            best: best.map(str::to_string),
            depth: 12,
        }
    }

    const START: &str = "rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1";

    fn total(counters: &[Counter], category: Category) -> (u32, u32) {
        counters
            .iter()
            .filter(|c| c.category == category)
            .fold((0, 0), |(o, f), c| (o + c.opportunities, f + c.failures))
    }

    #[test]
    fn category_codes_and_keys_round_trip_and_never_collide() {
        let all = Category::all();
        assert_eq!(all.len(), 1 + 7 + 7 + 2);
        for c in &all {
            assert_eq!(Category::from_code(c.code()), Some(*c));
            assert_eq!(Category::from_key(&c.key()), Some(*c));
        }
        let mut codes: Vec<u16> = all.iter().map(|c| c.code()).collect();
        codes.sort();
        codes.dedup();
        assert_eq!(codes.len(), all.len());
    }

    #[test]
    fn fools_mate_counts_one_failure_for_white_and_none_for_black() {
        // 1. f3 e5 2. g4 Qh4#: White's second move walks into mate in one.
        let moves = [mv("f2f3"), mv("e7e5"), mv("g2g4"), mv("d8h4")];
        let evals = [
            ev(20, Some("e2e4")),
            ev(20, Some("e7e5")),
            ev(20, Some("e2e4")),
            ev(-MATE_VALUE + 1, Some("d8h4")),
            ev(-MATE_VALUE, None),
        ];
        let c = count(
            START,
            &moves,
            &evals,
            (Some("w"), Some("b")),
            Opponent::Human,
        )
        .unwrap();
        // White had two moves: f3 lost 0 (20 -> -20 from White's side is a 40 cp slip, below 50), g4 lost everything.
        let (opps, fails) = total(
            &c.iter()
                .filter(|x| x.subject == "w")
                .cloned()
                .collect::<Vec<_>>(),
            Category::Accuracy,
        );
        assert_eq!((opps, fails), (2, 1));
        let (opps, fails) = total(
            &c.iter()
                .filter(|x| x.subject == "b")
                .cloned()
                .collect::<Vec<_>>(),
            Category::Accuracy,
        );
        assert_eq!((opps, fails), (2, 0));
        // Black's mating move was a chance to find mate, and was found.
        let black: Vec<Counter> = c.into_iter().filter(|x| x.subject == "b").collect();
        assert_eq!(total(&black, Category::Missed(Motif::Mate)), (1, 0));
    }

    #[test]
    fn the_computers_side_is_never_counted() {
        let moves = [mv("e2e4"), mv("e7e5")];
        let evals = [ev(20, Some("e2e4")), ev(20, Some("e7e5")), ev(20, None)];
        let c = count(START, &moves, &evals, (Some("w"), None), Opponent::BotEasy).unwrap();
        assert!(c.iter().all(|x| x.subject == "w"));
        assert!(c.iter().all(|x| x.opponent == Opponent::BotEasy));
        assert_eq!(total(&c, Category::Accuracy), (1, 0));
    }

    #[test]
    fn a_mismatch_between_moves_and_evaluations_is_refused() {
        let r = count(
            START,
            &[mv("e2e4")],
            &[ev(0, None)],
            (Some("w"), None),
            Opponent::Human,
        );
        assert!(r.is_err());
    }

    #[test]
    fn failing_cannot_lower_the_number_of_chances() {
        // The same chance (the engine's best move is a mate in one) with the best move played and with a blunder instead.
        let fen = "6k1/5ppp/8/8/8/8/5PPP/R5K1 w - - 0 1";
        let found = count(
            fen,
            &[mv("a1a8")],
            &[ev(MATE_VALUE - 1, Some("a1a8")), ev(-MATE_VALUE, None)],
            (Some("w"), None),
            Opponent::Human,
        )
        .unwrap();
        let missed = count(
            fen,
            &[mv("g1h1")],
            &[ev(MATE_VALUE - 1, Some("a1a8")), ev(0, Some("a1a8"))],
            (Some("w"), None),
            Opponent::Human,
        )
        .unwrap();
        assert_eq!(total(&found, Category::Missed(Motif::Mate)), (1, 0));
        assert_eq!(total(&missed, Category::Missed(Motif::Mate)), (1, 1));
        assert_eq!(total(&found, Category::Missed(Motif::BackRank)), (1, 0));
    }

    #[test]
    fn standing_much_better_or_worse_opens_the_matching_category() {
        let moves = [mv("e2e4"), mv("e7e5")];
        let evals = [ev(500, Some("e2e4")), ev(500, Some("e7e5")), ev(500, None)];
        let c = count(
            START,
            &moves,
            &evals,
            (Some("w"), Some("b")),
            Opponent::Human,
        )
        .unwrap();
        let white: Vec<Counter> = c.iter().filter(|x| x.subject == "w").cloned().collect();
        let black: Vec<Counter> = c.iter().filter(|x| x.subject == "b").cloned().collect();
        assert_eq!(total(&white, Category::ConvertAdvantage).0, 1);
        assert_eq!(total(&white, Category::HoldDefence).0, 0);
        assert_eq!(total(&black, Category::HoldDefence).0, 1);
    }
}
