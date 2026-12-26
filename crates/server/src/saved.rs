//! How a game's analysis and the review's evaluations are written to the database (as JSON).

use chess_core::{Color, MoveClassification, Score};
use engine::EngineLine;
use serde::{Deserialize, Serialize};

use crate::domain::{MoveAssessment, PositionEval};
use crate::store::StoreError;
use crate::store::convert::{color_name, parse_color};

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
enum SavedScore {
    Cp(i32),
    Mate(i32),
}

impl From<Score> for SavedScore {
    fn from(s: Score) -> SavedScore {
        match s {
            Score::Centipawns(v) => SavedScore::Cp(v),
            Score::Mate(v) => SavedScore::Mate(v),
        }
    }
}

impl From<SavedScore> for Score {
    fn from(s: SavedScore) -> Score {
        match s {
            SavedScore::Cp(v) => Score::Centipawns(v),
            SavedScore::Mate(v) => Score::Mate(v),
        }
    }
}

#[derive(Serialize, Deserialize)]
struct SavedLine {
    multipv: u32,
    depth: u32,
    score: SavedScore,
    uci: Vec<String>,
    san: Vec<String>,
}

impl From<&EngineLine> for SavedLine {
    fn from(l: &EngineLine) -> SavedLine {
        SavedLine {
            multipv: l.multipv,
            depth: l.depth,
            score: l.score.into(),
            uci: l.uci.clone(),
            san: l.san.clone(),
        }
    }
}

impl From<SavedLine> for EngineLine {
    fn from(l: SavedLine) -> EngineLine {
        EngineLine {
            multipv: l.multipv,
            depth: l.depth,
            score: l.score.into(),
            uci: l.uci,
            san: l.san,
        }
    }
}

#[derive(Serialize, Deserialize)]
struct SavedAssessment {
    mover: String,
    move_uci: String,
    move_san: String,
    before: SavedScore,
    after: SavedScore,
    centipawn_loss: i32,
    classification: String,
    best_move_uci: String,
    best_move_san: String,
    depth: u32,
}

#[derive(Serialize, Deserialize)]
struct SavedAnalysis {
    lines: Vec<SavedLine>,
    last: Option<SavedAssessment>,
}

#[derive(Serialize, Deserialize)]
struct SavedEval {
    line: Option<SavedLine>,
    best: Option<String>,
    depth: u32,
}

fn corrupt(e: impl std::fmt::Display) -> StoreError {
    StoreError::Corrupt(format!("saved analysis: {e}"))
}

/// `None` when there is nothing to keep.
pub fn write_analysis(lines: &[EngineLine], last: Option<&MoveAssessment>) -> Option<String> {
    if lines.is_empty() && last.is_none() {
        return None;
    }
    let saved = SavedAnalysis {
        lines: lines.iter().map(SavedLine::from).collect(),
        last: last.map(|a| SavedAssessment {
            mover: color_name(a.mover).to_string(),
            move_uci: a.move_uci.clone(),
            move_san: a.move_san.clone(),
            before: a.before.into(),
            after: a.after.into(),
            centipawn_loss: a.centipawn_loss,
            classification: a.classification.label().to_string(),
            best_move_uci: a.best_move_uci.clone(),
            best_move_san: a.best_move_san.clone(),
            depth: a.depth,
        }),
    };
    serde_json::to_string(&saved).ok()
}

pub fn read_analysis(json: &str) -> Result<(Vec<EngineLine>, Option<MoveAssessment>), StoreError> {
    let saved: SavedAnalysis = serde_json::from_str(json).map_err(corrupt)?;
    let last = saved
        .last
        .map(|a| {
            let mover: Color = parse_color(&a.mover)?;
            Ok::<_, StoreError>(MoveAssessment {
                mover,
                move_uci: a.move_uci,
                move_san: a.move_san,
                before: a.before.into(),
                after: a.after.into(),
                centipawn_loss: a.centipawn_loss,
                classification: MoveClassification::from_label(&a.classification)
                    .ok_or_else(|| corrupt(&a.classification))?,
                best_move_uci: a.best_move_uci,
                best_move_san: a.best_move_san,
                depth: a.depth,
            })
        })
        .transpose()?;
    Ok((
        saved.lines.into_iter().map(EngineLine::from).collect(),
        last,
    ))
}

pub fn write_eval(eval: &PositionEval) -> String {
    let saved = SavedEval {
        line: eval.line.as_ref().map(SavedLine::from),
        best: eval.best_uci.clone(),
        depth: eval.depth,
    };
    serde_json::to_string(&saved).unwrap_or_default()
}

pub fn read_eval(json: &str) -> Result<PositionEval, StoreError> {
    let saved: SavedEval = serde_json::from_str(json).map_err(corrupt)?;
    Ok(PositionEval {
        line: saved.line.map(EngineLine::from),
        best_uci: saved.best,
        depth: saved.depth,
    })
}
