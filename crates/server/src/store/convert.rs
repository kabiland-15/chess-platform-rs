//! Between the server's own types (games, plies, results) and the stored records.
//!
//! A game is stored as its start position and its list of moves. Loading replays the moves with the rules from
//! `chess-core`, so the positions are never stored twice and a stored game that cannot be replayed is noticed rather than
//! shown wrong.

use chess_core::{Color, GameResult, MoveClassification, Outcome, Position, Termination};

use super::{MoveRec, ResultRec, StoreError};
use crate::domain::Ply;
use crate::dto::termination_name;

fn corrupt(why: impl Into<String>) -> StoreError {
    StoreError::Corrupt(why.into())
}

pub fn color_name(color: Color) -> &'static str {
    match color {
        Color::White => "WHITE",
        Color::Black => "BLACK",
    }
}

pub fn parse_color(text: &str) -> Result<Color, StoreError> {
    match text {
        "WHITE" => Ok(Color::White),
        "BLACK" => Ok(Color::Black),
        other => Err(corrupt(format!("'{other}' is not a side"))),
    }
}

pub fn outcome_name(outcome: Outcome) -> &'static str {
    match outcome {
        Outcome::WhiteWin => "WHITE_WIN",
        Outcome::BlackWin => "BLACK_WIN",
        Outcome::Draw => "DRAW",
    }
}

fn parse_outcome(text: &str) -> Result<Outcome, StoreError> {
    match text {
        "WHITE_WIN" => Ok(Outcome::WhiteWin),
        "BLACK_WIN" => Ok(Outcome::BlackWin),
        "DRAW" => Ok(Outcome::Draw),
        other => Err(corrupt(format!("'{other}' is not an outcome"))),
    }
}

fn parse_termination(text: &str) -> Result<Termination, StoreError> {
    [
        Termination::Checkmate,
        Termination::Stalemate,
        Termination::InsufficientMaterial,
        Termination::SeventyFiveMoveRule,
        Termination::Resignation,
        Termination::Timeout,
        Termination::Agreement,
        Termination::Abandonment,
    ]
    .into_iter()
    .find(|t| termination_name(*t) == text)
    .ok_or_else(|| corrupt(format!("'{text}' is not a way for a game to end")))
}

pub fn result_rec(result: GameResult) -> ResultRec {
    ResultRec {
        outcome: outcome_name(result.outcome).to_string(),
        reason: termination_name(result.reason).to_string(),
    }
}

pub fn parse_result(rec: &ResultRec) -> Result<GameResult, StoreError> {
    Ok(GameResult {
        outcome: parse_outcome(&rec.outcome)?,
        reason: parse_termination(&rec.reason)?,
    })
}

pub fn moves_rec(plies: &[Ply]) -> Vec<MoveRec> {
    plies
        .iter()
        .map(|p| MoveRec {
            uci: p.uci.clone(),
            san: p.san.clone(),
            class: p.classification.map(|c| c.label().to_string()),
            think_ms: p.think_ms,
        })
        .collect()
}

/// Plays the stored moves from `start_fen` and returns the plies (with the position before and after each) and the
/// position reached.
pub fn replay(start_fen: &str, moves: &[MoveRec]) -> Result<(Vec<Ply>, Position), StoreError> {
    let mut position = Position::from_fen(start_fen).map_err(|e| corrupt(e.to_string()))?;
    let mut plies = Vec::with_capacity(moves.len());
    for m in moves {
        let played = position
            .play(&m.uci)
            .map_err(|e| corrupt(format!("the move {} cannot be replayed: {e}", m.uci)))?;
        plies.push(Ply {
            uci: played.uci.clone(),
            san: played.san.clone(),
            fen_before: played.before.fen(),
            fen_after: played.after.fen(),
            classification: m.class.as_deref().and_then(MoveClassification::from_label),
            think_ms: m.think_ms,
        });
        position = played.after;
    }
    Ok((plies, position))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_way_a_game_can_end_survives_storing() {
        for outcome in [Outcome::WhiteWin, Outcome::BlackWin, Outcome::Draw] {
            for reason in [
                Termination::Checkmate,
                Termination::Stalemate,
                Termination::InsufficientMaterial,
                Termination::SeventyFiveMoveRule,
                Termination::Resignation,
                Termination::Timeout,
                Termination::Agreement,
                Termination::Abandonment,
            ] {
                let result = GameResult { outcome, reason };
                assert_eq!(parse_result(&result_rec(result)).unwrap(), result);
            }
        }
        assert!(
            parse_result(&ResultRec {
                outcome: "WIN".into(),
                reason: "CHECKMATE".into()
            })
            .is_err()
        );
        assert!(
            parse_result(&ResultRec {
                outcome: "DRAW".into(),
                reason: "BOREDOM".into()
            })
            .is_err()
        );
    }

    #[test]
    fn a_game_is_replayed_from_its_moves() {
        let start = Position::start().fen();
        let moves: Vec<MoveRec> = ["e2e4", "e7e5", "g1f3"]
            .iter()
            .map(|u| MoveRec {
                uci: u.to_string(),
                san: String::new(),
                class: None,
                think_ms: None,
            })
            .collect();
        let (plies, end) = replay(&start, &moves).unwrap();
        assert_eq!(plies.len(), 3);
        assert_eq!(plies[2].san, "Nf3");
        assert_eq!(plies[0].fen_before, start);
        assert_eq!(plies[2].fen_after, end.fen());
        assert_eq!(plies[1].fen_after, plies[2].fen_before);
    }

    #[test]
    fn a_stored_game_that_cannot_be_replayed_is_reported() {
        let start = Position::start().fen();
        let moves = vec![MoveRec {
            uci: "e2e5".into(),
            san: String::new(),
            class: None,
            think_ms: None,
        }];
        assert!(matches!(
            replay(&start, &moves),
            Err(StoreError::Corrupt(_))
        ));
        assert!(matches!(
            replay("not a fen", &[]),
            Err(StoreError::Corrupt(_))
        ));
    }

    #[test]
    fn grades_are_kept() {
        let start = Position::start().fen();
        let moves = vec![MoveRec {
            uci: "e2e4".into(),
            san: "e4".into(),
            class: Some("Mistake".into()),
            think_ms: None,
        }];
        let (plies, _) = replay(&start, &moves).unwrap();
        assert_eq!(plies[0].classification, Some(MoveClassification::Mistake));
        assert_eq!(moves_rec(&plies)[0].class.as_deref(), Some("Mistake"));
    }

    #[test]
    fn think_time_is_stored_when_there_is_one_and_old_rows_without_it_still_load() {
        let moves = vec![
            MoveRec {
                uci: "e2e4".into(),
                san: "e4".into(),
                class: None,
                think_ms: Some(1500),
            },
            MoveRec {
                uci: "e7e5".into(),
                san: "e5".into(),
                class: None,
                think_ms: None,
            },
        ];
        let json = serde_json::to_string(&moves).unwrap();
        assert_eq!(
            json, r#"[{"u":"e2e4","s":"e4","t":1500},{"u":"e7e5","s":"e5"}]"#,
            "a move with no measured time stores nothing extra"
        );
        let old: Vec<MoveRec> = serde_json::from_str(r#"[{"u":"e2e4","s":"e4"}]"#).unwrap();
        assert_eq!(old[0].think_ms, None);
        let (plies, _) = replay(chess_core::START_FEN, &moves).unwrap();
        assert_eq!(plies[0].think_ms, Some(1500));
        assert_eq!(moves_rec(&plies), moves);
    }
}
