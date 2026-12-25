//! How a person plays: descriptive statistics, each with how many games it rests on and an interval, and none of them a verdict.
//!
//! Nothing here says a person *should* play differently. A style statistic is a count or a rate over games, kept apart by
//! opponent type, with the formula written in [`definition`]. There is **no single "aggression score"**: any one number would need
//! a justification this data cannot give.
//!
//! Two parts, as with the weaknesses: [`of_game`] reads one finished game into a [`GameStyle`] row per person (stored, replaced
//! with the findings), and [`assess`] adds rows up. A metric with fewer than [`MIN_SAMPLE`] games has no value, only its count.

use chess_core::{Color, Outcome, PieceType, Position};
use chrono::NaiveDateTime;

use crate::analysis::{AnalyseError, PlyEval, positions};
use crate::classify::finding_loss;
use crate::ports::{Opponent, SourceMove};
use crate::stats::wilson;
use crate::summary::GameSummary;
use crate::weakness::HORIZON_DAYS;

/// Fewer games than this and a style metric shows its count and nothing else.
pub const MIN_SAMPLE: u32 = 10;
/// Standing this many centipawns better, or worse, counts as having "reached" a winning or losing position.
pub const CLEAR: i32 = 300;

/// How one game ended for one person.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Score {
    Win,
    Draw,
    Loss,
}

impl Score {
    /// Permanent, stored.
    pub fn code(self) -> u8 {
        match self {
            Score::Win => 1,
            Score::Draw => 2,
            Score::Loss => 3,
        }
    }

    pub fn from_code(code: u8) -> Option<Score> {
        [Score::Win, Score::Draw, Score::Loss]
            .into_iter()
            .find(|s| s.code() == code)
    }

    fn of(outcome: Outcome, side: Color) -> Score {
        match (outcome, side) {
            (Outcome::Draw, _) => Score::Draw,
            (Outcome::WhiteWin, Color::White) | (Outcome::BlackWin, Color::Black) => Score::Win,
            _ => Score::Loss,
        }
    }
}

/// How one person played one game.
#[derive(Debug, Clone, PartialEq)]
pub struct GameStyle {
    pub subject: String,
    pub white: bool,
    pub opponent: Opponent,
    pub played_on: NaiveDateTime,
    /// `None` when the game has no result the coach can read.
    pub result: Option<Score>,
    /// The person's own moves.
    pub moves: u32,
    pub accuracy: Option<f64>,
    pub avg_think_ms: Option<u32>,
    /// The best and the worst the engine thought the person's position was in this game, in centipawns from their side.
    pub best_eval: i32,
    pub worst_eval: i32,
    /// Their own moves that took a piece.
    pub captures: u32,
    /// The half move at which the last queen left the board, when queens were on it at the start.
    pub queens_off_ply: Option<u32>,
    pub castled_on_move: Option<u32>,
    /// Moves made when the engine's best move was a capture or a check ("sharp"), and when it was neither ("quiet"); and how many
    /// of each gave away at least 50 centipawns and 2 points of winning chances.
    pub sharp_moves: u32,
    pub sharp_failures: u32,
    pub quiet_moves: u32,
    pub quiet_failures: u32,
    /// Their first move, and (as Black) the move it answered.
    pub first_san: Option<String>,
    pub vs_san: Option<String>,
}

/// What a game says about itself beyond its moves.
pub struct Context<'a> {
    pub opponent: Opponent,
    pub played_on: NaiveDateTime,
    pub result: Option<Outcome>,
    pub summary: Option<&'a GameSummary>,
}

fn queens(position: &Position) -> usize {
    position
        .pieces()
        .into_iter()
        .filter(|p| p.kind == PieceType::Queen)
        .count()
}

/// Reads a game into a row for each of its people.
pub fn of_game(
    start_fen: &str,
    moves: &[SourceMove],
    evals: &[PlyEval],
    subjects: (Option<&str>, Option<&str>),
    ctx: &Context,
) -> Result<Vec<GameStyle>, AnalyseError> {
    if evals.len() != moves.len() + 1 {
        return Err(AnalyseError::Unreadable(format!(
            "{} evaluations for {} moves",
            evals.len(),
            moves.len()
        )));
    }
    let all = positions(start_fen, moves)?;
    let sans: Vec<String> = moves
        .iter()
        .enumerate()
        .map(|(i, m)| all[i].san(&m.uci).unwrap_or_else(|_| m.uci.clone()))
        .collect();
    let outcome = ctx
        .result
        .or_else(|| all.last().and_then(|p| p.result()).map(|r| r.outcome));
    let queens_off_ply = (queens(&all[0]) > 0)
        .then(|| (1..all.len()).find(|&k| queens(&all[k]) == 0))
        .flatten()
        .map(|k| k as u32);
    let mut out = Vec::new();
    for (white, subject) in [(true, subjects.0), (false, subjects.1)] {
        let Some(subject) = subject else { continue };
        let side = if white { Color::White } else { Color::Black };
        let sign = if white { 1 } else { -1 };
        let mine = |i: usize| all[i].turn() == side;
        let (mut best, mut worst) = (i32::MIN, i32::MAX);
        for e in evals {
            best = best.max(sign * e.value);
            worst = worst.min(sign * e.value);
        }
        let mut row = GameStyle {
            subject: subject.to_string(),
            white,
            opponent: ctx.opponent,
            played_on: ctx.played_on,
            result: outcome.map(|o| Score::of(o, side)),
            moves: 0,
            accuracy: None,
            avg_think_ms: None,
            best_eval: best,
            worst_eval: worst,
            captures: 0,
            queens_off_ply,
            castled_on_move: None,
            sharp_moves: 0,
            sharp_failures: 0,
            quiet_moves: 0,
            quiet_failures: 0,
            first_san: None,
            vs_san: None,
        };
        let side_summary = ctx.summary.map(|s| if white { &s.white } else { &s.black });
        row.accuracy = side_summary.and_then(|s| s.accuracy);
        row.avg_think_ms = side_summary.and_then(|s| s.avg_think_ms);
        for (i, m) in moves.iter().enumerate().filter(|(i, _)| mine(*i)) {
            row.moves += 1;
            let san = &sans[i];
            if row.first_san.is_none() {
                row.first_san = Some(san.clone());
                if !white {
                    row.vs_san = sans.first().cloned();
                }
            }
            if san.contains('x') {
                row.captures += 1;
            }
            if row.castled_on_move.is_none() && (san.starts_with("O-O")) {
                row.castled_on_move = Some(row.moves);
            }
            let sharp = evals[i]
                .best
                .as_deref()
                .and_then(|b| all[i].san(b).ok())
                .is_some_and(|b| b.contains('x') || b.contains('+') || b.contains('#'));
            let played_best = evals[i].best.as_deref() == Some(m.uci.as_str());
            let failed = !played_best
                && finding_loss(sign * evals[i].value, sign * evals[i + 1].value).is_some();
            if sharp {
                row.sharp_moves += 1;
                row.sharp_failures += u32::from(failed);
            } else {
                row.quiet_moves += 1;
                row.quiet_failures += u32::from(failed);
            }
        }
        out.push(row);
    }
    Ok(out)
}

// ---------------------------------------------------------------------------------------------------- adding up

/// One number with what it rests on.
#[derive(Debug, Clone, PartialEq)]
pub struct Metric {
    pub key: &'static str,
    /// The games (or, for rates per move, the moves) it rests on.
    pub n: u32,
    /// `None` under [`MIN_SAMPLE`], or when there is nothing to measure.
    pub value: Option<f64>,
    pub interval: Option<(f64, f64)>,
}

/// A proportion with its Wilson interval.
fn share(key: &'static str, successes: u32, n: u32) -> Metric {
    let enough = n >= MIN_SAMPLE;
    Metric {
        key,
        n,
        value: (enough).then(|| f64::from(successes) / f64::from(n)),
        interval: if enough { wilson(successes, n) } else { None },
    }
}

/// A mean with a normal-approximation interval (mean plus or minus 1.96 standard errors). Rough for small samples, which is why
/// it is withheld below [`MIN_SAMPLE`].
fn mean(key: &'static str, values: &[f64]) -> Metric {
    let n = values.len() as u32;
    if n < MIN_SAMPLE {
        return Metric {
            key,
            n,
            value: None,
            interval: None,
        };
    }
    let m = values.iter().sum::<f64>() / f64::from(n);
    let var = values.iter().map(|v| (v - m).powi(2)).sum::<f64>() / f64::from(n - 1);
    let half = 1.959964 * (var / f64::from(n)).sqrt();
    Metric {
        key,
        n,
        value: Some(m),
        interval: Some((m - half, m + half)),
    }
}

/// The difference of two proportions with its Wald interval.
fn difference(key: &'static str, a: (u32, u32), b: (u32, u32)) -> Metric {
    let n = a.1.min(b.1);
    if a.1 < MIN_SAMPLE || b.1 < MIN_SAMPLE {
        return Metric {
            key,
            n,
            value: None,
            interval: None,
        };
    }
    let (pa, pb) = (
        f64::from(a.0) / f64::from(a.1),
        f64::from(b.0) / f64::from(b.1),
    );
    let se = (pa * (1.0 - pa) / f64::from(a.1) + pb * (1.0 - pb) / f64::from(b.1)).sqrt();
    let d = pa - pb;
    Metric {
        key,
        n,
        value: Some(d),
        interval: Some((d - 1.959964 * se, d + 1.959964 * se)),
    }
}

/// How often something happened (a count per first move, say).
#[derive(Debug, Clone, PartialEq)]
pub struct Tally {
    pub label: String,
    pub count: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Style {
    pub opponent: Opponent,
    pub games: u32,
    pub as_white: Record,
    pub as_black: Record,
    pub metrics: Vec<Metric>,
    /// First moves as White.
    pub opening_as_white: Vec<Tally>,
    /// As Black: the move answered and the reply, "e4 → c5".
    pub opening_as_black: Vec<Tally>,
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Record {
    pub wins: u32,
    pub draws: u32,
    pub losses: u32,
}

/// What the metrics are, in words: the formula and who is counted. `GET /coach/metrics` returns this verbatim.
pub fn definition(key: &str) -> Option<(&'static str, &'static str)> {
    Some(match key {
        "scoreAsWhite" => (
            "Share of points as White",
            "(wins + half the draws) / games as White with a result. The interval treats a draw as half a game, so it is approximate.",
        ),
        "scoreAsBlack" => (
            "Share of points as Black",
            "(wins + half the draws) / games as Black with a result. The interval treats a draw as half a game, so it is approximate.",
        ),
        "conversion" => (
            "Converting a winning position",
            "Of the games in which the engine at some point had you at least 3 pawns ahead, the share you won.",
        ),
        "resilience" => (
            "Saving a losing position",
            "Of the games in which the engine at some point had you at least 3 pawns behind, the share you drew or won.",
        ),
        "sharpFailureRate" => (
            "Mistakes in sharp positions",
            "Of your moves where the engine's best move was a capture or a check, the share that gave away at least 50 centipawns and 2 points of winning chances. Counted in moves.",
        ),
        "quietFailureRate" => (
            "Mistakes in quiet positions",
            "The same, for moves where the engine's best move was neither a capture nor a check. Counted in moves.",
        ),
        "sharpMinusQuiet" => (
            "Sharp compared with quiet",
            "Sharp rate minus quiet rate (Wald interval). Above zero: you go wrong more when the position is tactical. Counted in moves.",
        ),
        "queensOffShare" => (
            "Games where the queens came off",
            "Share of games in which both queens left the board.",
        ),
        "queensOffPly" => (
            "When the queens came off",
            "Average half move at which the last queen left the board, in the games where it happened.",
        ),
        "capturesPerGame" => (
            "Captures per game",
            "Average number of your own moves that took a piece.",
        ),
        "castledShare" => (
            "Games in which you castled",
            "Share of games in which you castled.",
        ),
        "castledOnMove" => (
            "When you castle",
            "Average move number of your castling, in the games where you did.",
        ),
        "gameLength" => ("Game length", "Average number of your own moves."),
        "accuracy" => (
            "Accuracy",
            "Average of the per-game accuracy figure (0 to 100; not comparable with other sites' figures).",
        ),
        "thinkSeconds" => (
            "Time per move",
            "Average seconds per move, in games where it was measured.",
        ),
        _ => return None,
    })
}

pub const KEYS: [&str; 15] = [
    "scoreAsWhite",
    "scoreAsBlack",
    "conversion",
    "resilience",
    "sharpFailureRate",
    "quietFailureRate",
    "sharpMinusQuiet",
    "queensOffShare",
    "queensOffPly",
    "capturesPerGame",
    "castledShare",
    "castledOnMove",
    "gameLength",
    "accuracy",
    "thinkSeconds",
];

fn points(r: &Record) -> f64 {
    f64::from(r.wins) + f64::from(r.draws) / 2.0
}

/// A person's style over the last 90 days, one entry per kind of opponent they have games against.
pub fn assess(rows: &[GameStyle], now: NaiveDateTime) -> Vec<Style> {
    let mut out = Vec::new();
    for opponent in Opponent::ALL {
        let rs: Vec<&GameStyle> = rows
            .iter()
            .filter(|r| r.opponent == opponent)
            .filter(|r| (0..HORIZON_DAYS).contains(&(now - r.played_on).num_days()))
            .collect();
        if rs.is_empty() {
            continue;
        }
        let record = |white: bool| {
            let mut r = Record::default();
            for g in rs.iter().filter(|g| g.white == white) {
                match g.result {
                    Some(Score::Win) => r.wins += 1,
                    Some(Score::Draw) => r.draws += 1,
                    Some(Score::Loss) => r.losses += 1,
                    None => {}
                }
            }
            r
        };
        let (white, black) = (record(true), record(false));
        let decided = |r: &Record| r.wins + r.draws + r.losses;
        let score = |key: &'static str, r: &Record| {
            let n = decided(r);
            let enough = n >= MIN_SAMPLE;
            // A draw counts as half a game: a Wilson interval on points over games, which is approximate.
            Metric {
                key,
                n,
                value: enough.then(|| points(r) / f64::from(n)),
                interval: if enough {
                    wilson_points(points(r), n)
                } else {
                    None
                },
            }
        };
        let reached = |f: &dyn Fn(&GameStyle) -> bool, ok: &dyn Fn(Score) -> bool| {
            let games: Vec<Score> = rs
                .iter()
                .filter(|g| f(g))
                .filter_map(|g| g.result)
                .collect();
            (
                games.iter().filter(|s| ok(**s)).count() as u32,
                games.len() as u32,
            )
        };
        let (won, up) = reached(&|g| g.best_eval >= CLEAR, &|s| s == Score::Win);
        let (saved, down) = reached(&|g| g.worst_eval <= -CLEAR, &|s| s != Score::Loss);
        let sum = |f: &dyn Fn(&GameStyle) -> u32| rs.iter().map(|g| f(g)).sum::<u32>();
        let sharp = (sum(&|g| g.sharp_failures), sum(&|g| g.sharp_moves));
        let quiet = (sum(&|g| g.quiet_failures), sum(&|g| g.quiet_moves));
        let castled: Vec<f64> = rs
            .iter()
            .filter_map(|g| g.castled_on_move.map(f64::from))
            .collect();
        let queens: Vec<f64> = rs
            .iter()
            .filter_map(|g| g.queens_off_ply.map(f64::from))
            .collect();
        let queens_games = rs.iter().filter(|g| g.queens_off_ply.is_some()).count() as u32;
        let accuracy: Vec<f64> = rs.iter().filter_map(|g| g.accuracy).collect();
        let think: Vec<f64> = rs
            .iter()
            .filter_map(|g| g.avg_think_ms.map(|ms| f64::from(ms) / 1000.0))
            .collect();
        let games = rs.len() as u32;
        let mut sharp_rate = share("sharpFailureRate", sharp.0, sharp.1);
        let mut quiet_rate = share("quietFailureRate", quiet.0, quiet.1);
        sharp_rate.n = sharp.1;
        quiet_rate.n = quiet.1;
        let metrics = vec![
            score("scoreAsWhite", &white),
            score("scoreAsBlack", &black),
            share("conversion", won, up),
            share("resilience", saved, down),
            sharp_rate,
            quiet_rate,
            difference("sharpMinusQuiet", sharp, quiet),
            share("queensOffShare", queens_games, games),
            mean("queensOffPly", &queens),
            mean(
                "capturesPerGame",
                &rs.iter().map(|g| f64::from(g.captures)).collect::<Vec<_>>(),
            ),
            share("castledShare", castled.len() as u32, games),
            mean("castledOnMove", &castled),
            mean(
                "gameLength",
                &rs.iter().map(|g| f64::from(g.moves)).collect::<Vec<_>>(),
            ),
            mean("accuracy", &accuracy),
            mean("thinkSeconds", &think),
        ];
        let tally = |items: Vec<String>| {
            let mut counts: Vec<Tally> = Vec::new();
            for label in items {
                match counts.iter_mut().find(|t| t.label == label) {
                    Some(t) => t.count += 1,
                    None => counts.push(Tally { label, count: 1 }),
                }
            }
            counts.sort_by(|a, b| b.count.cmp(&a.count).then(a.label.cmp(&b.label)));
            counts
        };
        out.push(Style {
            opponent,
            games,
            as_white: white,
            as_black: black,
            metrics,
            opening_as_white: tally(
                rs.iter()
                    .filter(|g| g.white)
                    .filter_map(|g| g.first_san.clone())
                    .collect(),
            ),
            opening_as_black: tally(
                rs.iter()
                    .filter(|g| !g.white)
                    .filter_map(|g| {
                        Some(format!(
                            "{} → {}",
                            g.vs_san.as_ref()?,
                            g.first_san.as_ref()?
                        ))
                    })
                    .collect(),
            ),
        });
    }
    out
}

/// Wilson's interval for a share of points, where a draw is half a point: the points stand in for the successes.
fn wilson_points(points: f64, n: u32) -> Option<(f64, f64)> {
    if n == 0 {
        return None;
    }
    let z = 1.959964_f64;
    let (n, p) = (f64::from(n), points / f64::from(n));
    let denom = 1.0 + z * z / n;
    let centre = (p + z * z / (2.0 * n)) / denom;
    let half = z * (p * (1.0 - p) / n + z * z / (4.0 * n * n)).sqrt() / denom;
    Some(((centre - half).max(0.0), (centre + half).min(1.0)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use chess_core::score::MATE_VALUE;
    use chrono::NaiveDate;

    fn now() -> NaiveDateTime {
        NaiveDate::from_ymd_opt(2026, 6, 30)
            .unwrap()
            .and_hms_opt(12, 0, 0)
            .unwrap()
    }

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

    fn ctx() -> Context<'static> {
        Context {
            opponent: Opponent::Human,
            played_on: now(),
            result: None,
            summary: None,
        }
    }

    #[test]
    fn a_game_is_read_into_a_row_for_each_person_with_the_result_from_the_final_position() {
        // 1. f3 e5 2. g4 Qh4#
        let moves = [mv("f2f3"), mv("e7e5"), mv("g2g4"), mv("d8h4")];
        let evals = [
            ev(20, Some("e2e4")),
            ev(20, Some("e7e5")),
            ev(20, Some("e2e4")),
            ev(-MATE_VALUE + 1, Some("d8h4")),
            ev(-MATE_VALUE, None),
        ];
        let rows = of_game(START, &moves, &evals, (Some("w"), Some("b")), &ctx()).unwrap();
        let (w, b) = (&rows[0], &rows[1]);
        assert_eq!((w.result, b.result), (Some(Score::Loss), Some(Score::Win)));
        assert_eq!((w.moves, b.moves), (2, 2));
        assert_eq!(w.first_san.as_deref(), Some("f3"));
        assert_eq!(
            (b.first_san.as_deref(), b.vs_san.as_deref()),
            (Some("e5"), Some("f3"))
        );
        assert_eq!(w.worst_eval, -MATE_VALUE, "mated at the end");
        assert_eq!(b.best_eval, MATE_VALUE);
        assert_eq!(w.captures + b.captures, 0);
        // Black's last move was a sharp one (a check, the engine's own choice) and was found.
        assert_eq!((b.sharp_moves, b.sharp_failures), (1, 0));
        // White's g4 gave everything away and the engine's best was quiet.
        assert_eq!((w.quiet_moves, w.quiet_failures), (2, 1));
        assert_eq!(w.castled_on_move, None);
        assert_eq!(w.queens_off_ply, None);
    }

    #[test]
    fn a_recorded_result_wins_over_the_position_and_the_computer_has_no_row() {
        let moves = [mv("e2e4"), mv("e7e5")];
        let evals = [ev(20, None), ev(20, None), ev(20, None)];
        let c = Context {
            result: Some(Outcome::Draw),
            ..ctx()
        };
        let rows = of_game(START, &moves, &evals, (Some("w"), None), &c).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].result, Some(Score::Draw));
    }

    #[test]
    fn queens_leaving_the_board_and_castling_are_noticed() {
        // White castles on its fourth move; each side takes one pawn; the queens stay on the board.
        let moves = [
            mv("e2e4"),
            mv("e7e5"),
            mv("g1f3"),
            mv("b8c6"),
            mv("f1e2"),
            mv("g8f6"),
            mv("e1g1"),
            mv("d7d5"),
            mv("e4d5"),
            mv("d8d5"),
        ];
        let evals: Vec<PlyEval> = (0..=moves.len()).map(|_| ev(0, None)).collect();
        let rows = of_game(START, &moves, &evals, (Some("w"), Some("b")), &ctx()).unwrap();
        assert_eq!(rows[0].castled_on_move, Some(4));
        assert_eq!(rows[0].captures, 1);
        assert_eq!(rows[1].captures, 1);
        assert_eq!(
            rows[0].queens_off_ply, None,
            "only Black's queen has moved, none has been taken"
        );
    }

    fn row(i: usize, days: i64, white: bool, result: Score, best: i32, worst: i32) -> GameStyle {
        GameStyle {
            subject: "p".into(),
            white,
            opponent: Opponent::Human,
            played_on: now() - chrono::Duration::days(days % 80 + (i as i64 % 3)),
            result: Some(result),
            moves: 30 + (i as u32 % 7),
            accuracy: Some(70.0 + (i % 11) as f64),
            avg_think_ms: Some(4000),
            best_eval: best,
            worst_eval: worst,
            captures: 4,
            queens_off_ply: i.is_multiple_of(2).then_some(30),
            castled_on_move: Some(5 + (i as u32 % 3)),
            sharp_moves: 10,
            sharp_failures: 3,
            quiet_moves: 20,
            quiet_failures: 2,
            first_san: Some(if white { "e4".into() } else { "e5".into() }),
            vs_san: (!white).then(|| "e4".into()),
        }
    }

    fn metric<'a>(s: &'a Style, key: &str) -> &'a Metric {
        s.metrics.iter().find(|m| m.key == key).unwrap()
    }

    #[test]
    fn nothing_is_said_about_a_handful_of_games_but_the_count() {
        let rows: Vec<GameStyle> = (0..4)
            .map(|i| row(i, 1, true, Score::Win, 100, -100))
            .collect();
        let s = &assess(&rows, now())[0];
        assert_eq!(s.games, 4);
        let m = metric(s, "scoreAsWhite");
        assert_eq!((m.n, m.value, m.interval), (4, None, None));
    }

    #[test]
    fn the_metrics_are_what_their_definitions_say() {
        // 30 games as White: 18 wins, 6 draws, 6 losses; 20 of them reached +300 (15 won); 10 reached -300 (4 not lost).
        let mut rows = Vec::new();
        for i in 0..30 {
            let result = match i {
                0..=17 => Score::Win,
                18..=23 => Score::Draw,
                _ => Score::Loss,
            };
            rows.push(row(i, i as i64, true, result, 0, 0));
        }
        for (k, r) in rows.iter_mut().enumerate() {
            r.best_eval = if k < 20 { 400 } else { 0 };
            r.worst_eval = if k >= 20 { -400 } else { 0 };
            if k < 15 {
                r.result = Some(Score::Win);
            }
        }
        // Make the arithmetic exact: games 0..15 win, 15..20 loss; 20..24 draw, 24..30 loss.
        for r in &mut rows[15..20] {
            r.result = Some(Score::Loss);
        }
        for r in &mut rows[20..24] {
            r.result = Some(Score::Draw);
        }
        for r in &mut rows[24..30] {
            r.result = Some(Score::Loss);
        }
        let s = &assess(&rows, now())[0];
        let conv = metric(s, "conversion");
        assert_eq!((conv.n, conv.value), (20, Some(0.75)));
        let res = metric(s, "resilience");
        assert_eq!((res.n, res.value), (10, Some(0.4)));
        let (lo, hi) = conv.interval.unwrap();
        assert!(lo < 0.75 && 0.75 < hi && lo > 0.0 && hi < 1.0);
        let white = metric(s, "scoreAsWhite");
        assert_eq!(white.n, 30);
        assert!((white.value.unwrap() - (15.0 + 2.0) / 30.0).abs() < 1e-12);
        // 30 failures of 100 sharp moves... per game 3 of 10: 90 of 300 sharp, 60 of 600 quiet.
        let sharp = metric(s, "sharpFailureRate");
        let quiet = metric(s, "quietFailureRate");
        assert_eq!((sharp.n, quiet.n), (300, 600));
        assert!((sharp.value.unwrap() - 0.3).abs() < 1e-12);
        let diff = metric(s, "sharpMinusQuiet");
        assert!((diff.value.unwrap() - 0.2).abs() < 1e-12);
        assert!(
            diff.interval.unwrap().0 > 0.0,
            "clearly more mistakes when sharp"
        );
        assert_eq!(
            s.opening_as_white,
            vec![Tally {
                label: "e4".into(),
                count: 30
            }]
        );
        assert_eq!(metric(s, "queensOffShare").value, Some(0.5));
        assert_eq!(metric(s, "queensOffPly").n, 15);
    }

    #[test]
    fn opponent_types_are_kept_apart_and_old_games_are_left_out() {
        let mut rows: Vec<GameStyle> = (0..12).map(|i| row(i, 1, true, Score::Win, 0, 0)).collect();
        let mut bots: Vec<GameStyle> = (0..12)
            .map(|i| row(i, 1, true, Score::Loss, 0, 0))
            .collect();
        for b in &mut bots {
            b.opponent = Opponent::BotHard;
        }
        let mut old = row(99, 1, true, Score::Win, 0, 0);
        old.played_on = now() - chrono::Duration::days(200);
        rows.extend(bots);
        rows.push(old);
        let all = assess(&rows, now());
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].opponent, Opponent::Human);
        assert_eq!(all[0].games, 12, "the old game is not counted");
        assert_eq!(metric(&all[0], "scoreAsWhite").value, Some(1.0));
        assert_eq!(metric(&all[1], "scoreAsWhite").value, Some(0.0));
    }

    #[test]
    fn every_metric_has_a_definition() {
        for k in KEYS {
            assert!(definition(k).is_some(), "{k}");
        }
    }
}
