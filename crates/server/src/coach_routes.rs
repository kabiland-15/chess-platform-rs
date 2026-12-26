//! `/api/v1/coach`: what the coach has done with a person's games. The analysing itself is done by the worker
//! (`chess-server worker`, a second process); these routes only read what it left in the database.

use axum::Json;
use axum::extract::{Path, Query, State};
use chrono::{Duration, NaiveDateTime, SecondsFormat, Utc};
use coach::counters::Category;
use coach::ports::Opponent;
use coach::weakness::{self, State as WeaknessState, Weakness, Window};
use coach::winprob::win_percent;
use coach::{ANALYSIS_VERSION, Discovery, lesson};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::auth::{Caller, Principal};
use crate::dto::ErrorBody;
use crate::error::ApiError;
use crate::routes::AppState;
use crate::store::GAME_IDLE_MINUTES;

pub(crate) fn person(caller: &Caller) -> Result<&Principal, ApiError> {
    caller.0.as_ref().ok_or_else(|| {
        ApiError::Conflict(
            "The coach follows a signed-in person's games, and this server is running with sign-in off.".into(),
        )
    })
}

pub(crate) fn at(t: NaiveDateTime) -> String {
    t.and_utc().to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn discovery(state: &AppState, now: NaiveDateTime) -> Discovery {
    let c = &state.coach_config;
    Discovery {
        now,
        window_days: c.window_days.max(1),
        import_window_days: c.import_window_days.max(1),
        min_plies: c.min_plies,
        idle_minutes: GAME_IDLE_MINUTES,
        version: ANALYSIS_VERSION,
    }
}

#[utoipa::path(
    get, path = "/api/v1/coach/status", tag = "Coach", security(("bearer" = [])),
    summary = "How far the coach has got with your games",
    description = "How many of your games the coach has analysed (`analysed`), skipped because they were too short or could not be read (`skipped`), and is still to do (`waiting`: finished games of the last `windowDays` days, and imported games of the last `importWindowDays`). Older games are not analysed. When the coach is switched off, or the server keeps everything in memory (a separate worker cannot see it), `enabled` is false and `reason` says why.",
    responses(
        (status = 200, description = "The progress."),
        (status = 401, description = "Not signed in.", body = ErrorBody),
        (status = 409, description = "The server runs with sign-in off.", body = ErrorBody),
        (status = 503, description = "The database could not be reached.", body = ErrorBody),
    )
)]
pub(crate) async fn status(
    State(state): State<AppState>,
    caller: Caller,
) -> Result<Json<Value>, ApiError> {
    let who = person(&caller)?;
    let c = &state.coach_config;
    let off = |reason: &str| {
        Json(json!({
            "enabled": false,
            "reason": reason,
            "windowDays": c.window_days,
            "importWindowDays": c.import_window_days,
            "depth": c.depth,
        }))
    };
    if !c.enabled {
        return Ok(off(
            "The coach is switched off on this server (CHESS_COACH_ENABLED).",
        ));
    }
    let Some(store) = state.coach.as_ref() else {
        return Ok(off(
            "The coach needs the database: its worker is a second process and cannot see games kept in this server's memory.",
        ));
    };
    let s = store
        .status_of(&discovery(&state, Utc::now().naive_utc()), &who.subject)
        .await
        .map_err(|e| ApiError::Storage(e.to_string()))?;
    Ok(Json(json!({
        "enabled": true,
        "windowDays": c.window_days,
        "importWindowDays": c.import_window_days,
        "depth": c.depth,
        "analysed": s.analysed,
        "skipped": s.skipped,
        "waiting": s.waiting,
        "lastAnalysedAt": s.last_analysed_at.map(at),
    })))
}

#[utoipa::path(
    get, path = "/api/v1/coach/games/{kind}/{id}", tag = "Coach", security(("bearer" = [])),
    summary = "What the coach found in one of your games",
    description = "`kind` is `match` (a game against a person), `game` (a game against the computer) or `imported` (a game you imported). For each side: how many moves were played, how many inaccuracies, mistakes and blunders (graded by the same limits as the board's own analysis), the average win probability given away per move, an accuracy figure, how that was spread over opening, middlegame and endgame, and how long moves took when that was measured. `evals` is the engine's evaluation of every position, from White's point of view. Only the people who played the game may read it; for anyone else, and for a game not analysed (yet), the answer is 404.",
    params(
        ("kind" = String, Path, description = "`match`, `game` or `imported`."),
        ("id" = String, Path, description = "The match or game id."),
    ),
    responses(
        (status = 200, description = "The analysis."),
        (status = 401, description = "Not signed in.", body = ErrorBody),
        (status = 404, description = "Not analysed, not yours, or no such game.", body = ErrorBody),
        (status = 409, description = "The server runs with sign-in off.", body = ErrorBody),
        (status = 503, description = "The database could not be reached.", body = ErrorBody),
    )
)]
pub(crate) async fn game(
    State(state): State<AppState>,
    caller: Caller,
    Path((kind, id)): Path<(String, String)>,
) -> Result<Json<Value>, ApiError> {
    let who = person(&caller)?;
    let nothing = || {
        ApiError::NotFound(
            "The coach has no analysis of this game for you. It may not be finished, may be older than the coach looks back, or may not be yours."
                .into(),
        )
    };
    let kind = match kind.to_ascii_lowercase().as_str() {
        "match" => "MATCH",
        "game" => "GAME",
        "imported" => "IMPORTED",
        _ => return Err(nothing()),
    };
    let Some(store) = state.coach.as_ref() else {
        return Err(nothing());
    };
    let record = store
        .load_analysis(kind, &id, ANALYSIS_VERSION)
        .await
        .map_err(|e| ApiError::Storage(e.to_string()))?
        .ok_or_else(nothing)?;
    let white = record.white.as_deref() == Some(who.subject.as_str());
    let black = record.black.as_deref() == Some(who.subject.as_str());
    if !white && !black {
        return Err(nothing());
    }
    Ok(Json(json!({
        "kind": record.source_kind,
        "id": record.source_id,
        "status": record.status,
        "reason": record.reason,
        "depth": record.depth,
        "engine": record.engine,
        "plies": record.plies,
        "yourSide": match (white, black) { (true, true) => "both", (true, false) => "white", _ => "black" },
        "playedAt": at(record.played_at),
        "analysedAt": at(record.analysed_at),
        "summary": record.summary,
        "evals": record.evals,
    })))
}

/// A game the person played, with everything the coach kept about it.
struct MyGame {
    record: coach::AnalysisRecord,
    classified: coach::Classification,
    source: coach::GameSource,
    white: bool,
    black: bool,
}

async fn my_game(
    state: &AppState,
    subject: &str,
    kind: &str,
    id: &str,
) -> Result<MyGame, ApiError> {
    let nothing = || {
        ApiError::NotFound(
            "The coach has no findings for this game and you. It may not be analysed yet, may be older than the coach looks back, or may not be yours."
                .into(),
        )
    };
    let kind = match kind.to_ascii_lowercase().as_str() {
        "match" => "MATCH",
        "game" => "GAME",
        "imported" => "IMPORTED",
        _ => return Err(nothing()),
    };
    let Some(store) = state.coach.as_ref() else {
        return Err(nothing());
    };
    let storage = |e: coach::StoreError| ApiError::Storage(e.to_string());
    let record = store
        .load_analysis(kind, id, ANALYSIS_VERSION)
        .await
        .map_err(storage)?
        .ok_or_else(nothing)?;
    let white = record.white.as_deref() == Some(subject);
    let black = record.black.as_deref() == Some(subject);
    if !white && !black {
        return Err(nothing());
    }
    let classified = store
        .load_classification(kind, id, ANALYSIS_VERSION)
        .await
        .map_err(storage)?
        .ok_or_else(nothing)?;
    let source = store
        .load_source(kind, id)
        .await
        .map_err(storage)?
        .ok_or_else(nothing)?;
    Ok(MyGame {
        record,
        classified,
        source,
        white,
        black,
    })
}

#[utoipa::path(
    get, path = "/api/v1/coach/games/{kind}/{id}/findings", tag = "Coach", security(("bearer" = [])),
    summary = "Your moves in one game that gave something away",
    description = "Only your own moves, and only those that gave away at least 50 centipawns and a real share of the winning chances. Each has its grade, what the engine preferred (`bestSan`), the position before it (`fen`) so a board can be shown, and **tags**: what the better move did (`role` MISSED: for instance a fork or a mate you did not play) or what your move let the engine do in reply (`role` ALLOWED). A tag's `score` is strength of evidence from fixed rules, from 0 to 100, **not a probability**, and `basis` lists the facts it rests on. A move with no tags is a loss the rules could not explain; the coach does not guess a reason. Tags describe the single move that followed, not a line. 404 for a game that is not yours, not analysed, or not classified yet.",
    params(
        ("kind" = String, Path, description = "`match`, `game` or `imported`."),
        ("id" = String, Path, description = "The match or game id."),
    ),
    responses(
        (status = 200, description = "The findings, with the opening features of your side."),
        (status = 401, description = "Not signed in.", body = ErrorBody),
        (status = 404, description = "Not yours, not analysed or not classified yet.", body = ErrorBody),
        (status = 409, description = "The server runs with sign-in off.", body = ErrorBody),
        (status = 503, description = "The database could not be reached.", body = ErrorBody),
    )
)]
pub(crate) async fn findings(
    State(state): State<AppState>,
    caller: Caller,
    Path((kind, id)): Path<(String, String)>,
) -> Result<Json<Value>, ApiError> {
    let who = person(&caller)?;
    let MyGame {
        record,
        classified,
        source,
        white,
        black,
    } = my_game(&state, &who.subject, &kind, &id).await?;
    let fens: Vec<String> = coach::analysis::positions(&source.start_fen, &source.moves)
        .map(|all| all.iter().map(|p| p.fen()).collect())
        .unwrap_or_default();
    let mine: Vec<Value> = classified
        .findings
        .iter()
        .filter(|f| f.subject == who.subject)
        .map(|f| {
            let mut v = serde_json::to_value(f).unwrap_or(Value::Null);
            v["fen"] = fens
                .get(f.ply as usize - 1)
                .map_or(Value::Null, |s| json!(s));
            v["tags"] = tags_json(&f.tags);
            v
        })
        .collect();
    let features = classified.features.as_ref().map(|f| match (white, black) {
        (true, false) => json!(f.white),
        (false, true) => json!(f.black),
        _ => json!({ "white": f.white, "black": f.black }),
    });
    Ok(Json(json!({
        "kind": record.source_kind,
        "id": record.source_id,
        "yourSide": match (white, black) { (true, true) => "both", (true, false) => "white", _ => "black" },
        "classifier": classified.classifier,
        "findings": mine,
        "features": features,
    })))
}

fn tags_json(tags: &[coach::Tag]) -> Value {
    tags.iter()
        .map(|t| {
            json!({
                "motif": t.motif.key(),
                "title": t.motif.title(),
                "role": t.role.key(),
                "score": t.score,
                "move": t.shown_by,
                "squares": t.squares,
                "basis": t.basis,
            })
        })
        .collect()
}

/// How many games the list of lessons goes back.
const LESSONS_LISTED: u32 = 30;

#[utoipa::path(
    get, path = "/api/v1/coach/lessons", tag = "Coach", security(("bearer" = [])),
    summary = "Your analysed games, with where each one turned",
    description = "Your newest analysed games (at most 30). For each: how many inaccuracies, mistakes and blunders **you** made, and `turningPoint`: your move that took a winning or level position to a losing one (winning is a 70% chance or better, losing 30% or worse, both from the engine's evaluation). Of several such moves it is the one that gave the most away; `null` when no single move did that.",
    responses(
        (status = 200, description = "The games, newest first. Empty when the coach is off or has analysed nothing."),
        (status = 401, description = "Not signed in.", body = ErrorBody),
        (status = 409, description = "The server runs with sign-in off.", body = ErrorBody),
        (status = 503, description = "The database could not be reached.", body = ErrorBody),
    )
)]
pub(crate) async fn lessons(
    State(state): State<AppState>,
    caller: Caller,
) -> Result<Json<Value>, ApiError> {
    let who = person(&caller)?;
    let Some(store) = state.coach.as_ref() else {
        return Ok(Json(json!({ "games": [] })));
    };
    let games = store
        .lesson_games(&who.subject, ANALYSIS_VERSION, LESSONS_LISTED)
        .await
        .map_err(|e| ApiError::Storage(e.to_string()))?;
    let games: Vec<Value> = games
        .iter()
        .map(|g| {
            let graded = |grade: &str| g.moves.iter().filter(|m| m.grade == grade).count();
            let turned = lesson::turning_point(g.moves.iter().map(|m| m.swing));
            let turning = turned.and_then(|ply| g.moves.iter().find(|m| m.swing.ply == ply));
            json!({
                "kind": g.kind,
                "id": g.id,
                "playedAt": at(g.played_at),
                "against": g.opponent.key(),
                "yourSide": side_of(g.white, g.black),
                "inaccuracies": graded("Inaccuracy"),
                "mistakes": graded("Mistake"),
                "blunders": graded("Blunder"),
                "turningPoint": turning.map(|m| json!({ "ply": m.swing.ply, "san": m.san })),
            })
        })
        .collect();
    Ok(Json(json!({ "games": games })))
}

fn side_of(white: bool, black: bool) -> &'static str {
    match (white, black) {
        (true, true) => "both",
        (true, false) => "white",
        _ => "black",
    }
}

#[utoipa::path(
    get, path = "/api/v1/coach/games/{kind}/{id}/lesson", tag = "Coach", security(("bearer" = [])),
    summary = "The lesson of one of your games",
    description = "Each of your moves that gave something away (the same moves as `findings`), ready to be shown on a board: the position before it (`fen`) with every legal move (`legalMoves`) so a better one can be tried, the position after what you played (`fenAfter`) and after what the engine preferred (`bestFenAfter`), how the position stood before and after (`WINNING`, `LEVEL` or `LOSING`, with the chances in percent), and the recorded reasons (`tags`). `turningPly` is the move that took a winning or level position to a losing one, or `null`. 404 in the same cases as `findings`.",
    params(
        ("kind" = String, Path, description = "`match`, `game` or `imported`."),
        ("id" = String, Path, description = "The match or game id."),
    ),
    responses(
        (status = 200, description = "The lesson."),
        (status = 401, description = "Not signed in.", body = ErrorBody),
        (status = 404, description = "Not yours, not analysed or not classified yet.", body = ErrorBody),
        (status = 409, description = "The server runs with sign-in off.", body = ErrorBody),
        (status = 503, description = "The database could not be reached.", body = ErrorBody),
    )
)]
pub(crate) async fn lesson_of_game(
    State(state): State<AppState>,
    caller: Caller,
    Path((kind, id)): Path<(String, String)>,
) -> Result<Json<Value>, ApiError> {
    let who = person(&caller)?;
    let mine = my_game(&state, &who.subject, &kind, &id).await?;
    let positions = coach::analysis::positions(&mine.source.start_fen, &mine.source.moves)
        .map_err(|e| ApiError::Storage(e.to_string()))?;
    let findings: Vec<_> = mine
        .classified
        .findings
        .iter()
        .filter(|f| f.subject == who.subject)
        .collect();
    let swing = |f: &coach::Finding| lesson::Swing {
        ply: f.ply,
        eval_before: f.eval_before,
        eval_after: f.eval_after,
        win_loss: f.win_loss,
    };
    let turning = lesson::turning_point(findings.iter().map(|f| swing(f)));
    let moments: Vec<Value> = findings
        .iter()
        .filter_map(|f| {
            let index = (f.ply as usize).checked_sub(1)?;
            let (before, after) = (positions.get(index)?, positions.get(index + 1)?);
            let best_after = f
                .best_uci
                .as_deref()
                .and_then(|uci| before.play(uci).ok())
                .map(|played| played.after.fen());
            Some(json!({
                "ply": f.ply,
                "moveNumber": before.fullmove_number(),
                "side": f.side,
                "san": f.san,
                "uci": f.uci,
                "bestSan": f.best_san,
                "bestUci": f.best_uci,
                "grade": f.grade,
                "phase": f.phase,
                "fen": before.fen(),
                "fenAfter": after.fen(),
                "bestFenAfter": best_after,
                "legalMoves": before.legal_moves().map(<[String]>::to_vec).unwrap_or_default(),
                "standingBefore": lesson::Standing::of(f.eval_before).key(),
                "standingAfter": lesson::Standing::of(f.eval_after).key(),
                "winBefore": win_percent(f.eval_before).round(),
                "winAfter": win_percent(f.eval_after).round(),
                "tags": tags_json(&f.tags),
            }))
        })
        .collect();
    Ok(Json(json!({
        "kind": mine.record.source_kind,
        "id": mine.record.source_id,
        "playedAt": at(mine.record.played_at),
        "yourSide": side_of(mine.white, mine.black),
        "turningPly": turning,
        "moments": moments,
    })))
}

#[utoipa::path(
    get, path = "/api/v1/coach/categories", tag = "Coach", security(("bearer" = [])),
    summary = "What the coach's tags mean",
    description = "Every motif a finding can be tagged with: its key, its title and the rule it is decided by, written out. And what MISSED and ALLOWED mean, and what a tag's `score` is.",
    responses((status = 200, description = "The list."), (status = 401, description = "Not signed in.", body = ErrorBody))
)]
pub(crate) async fn categories() -> Json<Value> {
    Json(json!({
        "classifier": coach::CLASSIFIER_VERSION,
        "minimumTagScore": coach::classify::MIN_TAG_SCORE,
        "scoreMeans": "Strength of evidence from fixed rules, 0 to 100. It is not a probability, and two tags with the same score are not equally likely to be right.",
        "roles": {
            "MISSED": "The move the engine preferred had this motif, and the player did not play it.",
            "ALLOWED": "The engine's reply to the player's move had this motif.",
        },
        "limits": "A tag describes the one move that followed. A motif two moves away is not seen, and a move that loses with no motif is left untagged.",
        "weaknessCategories": Category::all().iter().map(|c| json!({
            "key": c.key(), "title": c.title(), "definition": c.definition(),
        })).collect::<Vec<_>>(),
        "weaknessStates": states_json(),
        "motifs": coach::motifs::Motif::ALL.iter().map(|m| json!({
            "code": m.code(), "key": m.key(), "title": m.title(), "definition": m.definition(),
        })).collect::<Vec<_>>(),
    }))
}

// ------------------------------------------------------------------------------------------------ weaknesses

pub(crate) fn round(x: f64) -> Value {
    json!((x * 10_000.0).round() / 10_000.0)
}

fn window_json(w: &Window) -> Value {
    json!({
        "opportunities": w.opportunities,
        "failures": w.failures,
        "rate": w.rate.map(round),
        "interval": w.interval.map(|(lo, hi)| json!({ "low": round(lo), "high": round(hi) })),
    })
}

fn state_meaning(s: WeaknessState) -> &'static str {
    match s {
        WeaknessState::InsufficientData => {
            "Fewer than 20 chances so far: not enough games to say anything."
        }
        WeaknessState::NoWeakness => "Enough data, and no pattern that survives the tests.",
        WeaknessState::Emerging => "Elevated in the last 30 days, and the 60 before were not.",
        WeaknessState::Persistent => "Elevated in the last 30 days and in the 60 before.",
        WeaknessState::Improving => {
            "Was elevated; the last 30 days are clearly lower (the intervals do not overlap)."
        }
        WeaknessState::Situational => "Elevated in one phase of the game only.",
        WeaknessState::Resolved => {
            "Was a pattern 60 to 90 days ago and has been below the reference since."
        }
        WeaknessState::NoTrend => {
            "Elevated over the period, but the recent or the earlier part is too thin to say which way it is going."
        }
    }
}

fn states_json() -> Vec<Value> {
    [
        WeaknessState::InsufficientData,
        WeaknessState::NoWeakness,
        WeaknessState::Emerging,
        WeaknessState::Persistent,
        WeaknessState::Improving,
        WeaknessState::Situational,
        WeaknessState::Resolved,
        WeaknessState::NoTrend,
    ]
    .iter()
    .map(|s| json!({ "key": s.key(), "meaning": state_meaning(*s) }))
    .collect()
}

/// A warning for a category whose rule agreed poorly with Lichess's own labels, from the measurement in
/// `docs/coaching-architecture.md` 13.1 (first 300,000 puzzles, 2026-12-13). A weakness found by such a rule is shown, but not
/// as if it were as solid as one found by a rule that agreed.
fn caution(category: Category) -> Option<String> {
    use coach::motifs::Motif;
    let (motif, agreed) = match category {
        Category::Missed(m) | Category::Allowed(m) => (
            m,
            match m {
                Motif::Hanging => 16,
                Motif::Pin => 36,
                Motif::Discovered => 51,
                Motif::BackRank => 55,
                _ => return None,
            },
        ),
        _ => return None,
    };
    Some(format!(
        "The rule that recognises a {} agreed with Lichess's own labels in only {agreed}% of the cases tested (Lichess does not label everything, so the true figure is higher, but by an unknown amount). Treat this as a hint to look at the moves, not as a finding.",
        motif.key().replace('_', " ")
    ))
}

fn weakness_json(w: &Weakness) -> Value {
    json!({
        "category": w.category.key(),
        "title": w.category.title(),
        "opponent": w.opponent.key(),
        "phase": w.phase.map(|p| p.key()),
        "state": w.state.key(),
        "stateMeaning": state_meaning(w.state),
        "caution": caution(w.category),
        "opportunities": w.opportunities,
        "failures": w.failures,
        "games": w.games,
        "failingGames": w.failing_games,
        "rate": w.rate.map(round),
        "interval": w.interval.map(|(lo, hi)| json!({ "low": round(lo), "high": round(hi) })),
        "reference": {
            "rate": round(w.reference.rate),
            "source": w.reference.source.key(),
            "provisional": w.reference.source == weakness::ReferenceSource::Provisional,
            "people": w.reference.people,
        },
        "pValue": w.p_value,
        "windows": {
            "last30Days": window_json(&w.last_30),
            "last60Days": window_json(&w.last_60),
            "last90Days": window_json(&w.last_90),
        },
        "averageLoss": round(w.average_loss),
        "impact": round(w.impact),
        "reasons": w.reasons,
    })
}

/// The method, stated with every answer so a number is never shown without what it means.
fn method() -> Value {
    json!({
        "minimumOpportunities": weakness::MIN_OPPORTUNITIES,
        "minimumFailures": weakness::MIN_FAILURES,
        "minimumFailingGames": weakness::MIN_FAILING_GAMES,
        "interval": "Wilson 95%",
        "falseDiscoveryRate": weakness::FDR,
        "horizonDays": weakness::HORIZON_DAYS,
        "referenceFrom": format!("other people on this platform once at least {} of them have enough data; until then a fixed placeholder that has not been measured (`reference.provisional` is true)", weakness::MIN_PEERS),
        "impactMeans": "Percentage points of winning chances this costs you per game: chances per game, times how often it fails, times what a failure costs.",
        "opponentsAreNeverMixed": "Games against people, and against the computer at each strength, are counted apart.",
    })
}

pub(crate) async fn assessment(
    state: &AppState,
    subject: &str,
) -> Result<Option<(Vec<Weakness>, NaiveDateTime)>, ApiError> {
    if !state.coach_config.enabled {
        return Ok(None);
    }
    let Some(store) = state.coach.as_ref() else {
        return Ok(None);
    };
    let storage = |e: coach::StoreError| ApiError::Storage(e.to_string());
    let now = Utc::now().naive_utc();
    let since = now - Duration::days(weakness::HORIZON_DAYS);
    let rows = store
        .counters_of(subject, ANALYSIS_VERSION, since)
        .await
        .map_err(storage)?;
    let peers = store
        .peer_totals(
            subject,
            ANALYSIS_VERSION,
            since,
            now,
            weakness::MIN_OPPORTUNITIES,
        )
        .await
        .map_err(storage)?;
    Ok(Some((weakness::assess(&rows, &peers, now), now)))
}

#[derive(Deserialize)]
pub(crate) struct WeaknessQuery {
    /// `weaknesses` (default), `all`, or one state such as `PERSISTENT`.
    state: Option<String>,
    /// `HUMAN`, `BOT_EASY`, `BOT_MID`, `BOT_HARD` or `BOT`.
    opponent: Option<String>,
}

fn opponent_filter(q: &WeaknessQuery) -> Result<Option<Opponent>, ApiError> {
    q.opponent
        .as_deref()
        .map(|o| {
            Opponent::from_key(o).ok_or_else(|| {
                ApiError::Validation(vec![format!(
                    "`opponent` is HUMAN, BOT_EASY, BOT_MID, BOT_HARD or BOT, not \"{o}\"."
                )])
            })
        })
        .transpose()
}

#[utoipa::path(
    get, path = "/api/v1/coach/weaknesses", tag = "Coach", security(("bearer" = [])),
    summary = "What you keep getting wrong, with the evidence",
    description = "Recurring weaknesses computed from your finished games of the last 90 days. Each is a *category* (finding a fork, not allowing a mate, converting a winning position...) against one kind of opponent, with the numbers it rests on: **opportunities** (moves where the category was relevant, decided without looking at what you played), **failures** (of those, moves that gave away at least 50 centipawns and 2 points of winning chances), the rate with its **Wilson 95% interval**, the **reference** rate it is compared with, the 30, 60 and 90 day figures and a one-sided p-value. A weakness needs at least 20 opportunities, 5 failures in at least 4 different games, an interval wholly above the reference, and must survive Benjamini-Hochberg control of the false discovery rate over everything tested at once. Below 20 opportunities the answer is `INSUFFICIENT_DATA`, not a guess. The `reference` is other people's rate once at least 10 have enough data; until then a fixed placeholder that has **not been measured**, and `reference.provisional` says so. Games against people and against the computer at each strength are never mixed. `impact` ranks them by what each costs you per game. `state` filters: `weaknesses` (default: every state that is something to work on), `all`, or one state key.",
    params(
        ("state" = Option<String>, Query, description = "`weaknesses` (default), `all`, or one state: INSUFFICIENT_DATA, NO_WEAKNESS, EMERGING, PERSISTENT, IMPROVING, SITUATIONAL, RESOLVED, NO_TREND."),
        ("opponent" = Option<String>, Query, description = "Only games against this kind of opponent: HUMAN, BOT_EASY, BOT_MID, BOT_HARD or BOT."),
    ),
    responses(
        (status = 200, description = "The weaknesses, strongest impact first, and how many categories are in each state."),
        (status = 400, description = "An unknown state or opponent.", body = ErrorBody),
        (status = 401, description = "Not signed in.", body = ErrorBody),
        (status = 409, description = "The server runs with sign-in off.", body = ErrorBody),
        (status = 503, description = "The database could not be reached.", body = ErrorBody),
    )
)]
pub(crate) async fn weaknesses(
    State(state): State<AppState>,
    caller: Caller,
    Query(q): Query<WeaknessQuery>,
) -> Result<Json<Value>, ApiError> {
    let who = person(&caller)?;
    let opponent = opponent_filter(&q)?;
    let wanted = q.state.as_deref().unwrap_or("weaknesses");
    let one = match wanted.to_ascii_lowercase().as_str() {
        "weaknesses" | "all" => None,
        key => Some(WeaknessState::from_key(key).ok_or_else(|| {
            ApiError::Validation(vec![format!(
                "`state` is `weaknesses`, `all` or a state key, not \"{wanted}\"."
            )])
        })?),
    };
    let Some((all, now)) = assessment(&state, &who.subject).await? else {
        return Ok(Json(json!({
            "enabled": false,
            "reason": "The coach is switched off, or this server keeps everything in memory, where its worker cannot see the games.",
        })));
    };
    let all: Vec<Weakness> = all
        .into_iter()
        .filter(|w| opponent.is_none_or(|o| w.opponent == o))
        .collect();
    let mut counts = serde_json::Map::new();
    for w in &all {
        let n = counts.entry(w.state.key()).or_insert(json!(0));
        *n = json!(n.as_u64().unwrap_or(0) + 1);
    }
    let shown: Vec<Value> = all
        .iter()
        .filter(|w| match (wanted.to_ascii_lowercase().as_str(), one) {
            ("all", _) => true,
            (_, Some(s)) => w.state == s,
            _ => w.state.is_weakness(),
        })
        .map(weakness_json)
        .collect();
    Ok(Json(json!({
        "enabled": true,
        "asOf": at(now),
        "method": method(),
        "counts": counts,
        "weaknesses": shown,
    })))
}

#[utoipa::path(
    get, path = "/api/v1/coach/weaknesses/{category}", tag = "Coach", security(("bearer" = [])),
    summary = "One category in full, with examples from your games",
    description = "Every opponent type and state of one category (for example `MISSED_FORK`; `GET /coach/categories` lists them), whatever its state, with the costliest moves of yours in it as examples: the game and ply, what you played, what the engine preferred and what it cost. The examples are moves tagged with the category, so they are a subset of the failures: a move the rules could not explain is counted but not shown.",
    params(
        ("category" = String, Path, description = "A category key, such as MISSED_FORK, ALLOWED_MATE, CONVERT_ADVANTAGE, HOLD_DEFENCE or ACCURACY."),
        ("opponent" = Option<String>, Query, description = "Only games against this kind of opponent."),
    ),
    responses(
        (status = 200, description = "The category, per opponent type, with examples."),
        (status = 400, description = "An unknown opponent.", body = ErrorBody),
        (status = 401, description = "Not signed in.", body = ErrorBody),
        (status = 404, description = "No such category.", body = ErrorBody),
        (status = 409, description = "The server runs with sign-in off.", body = ErrorBody),
        (status = 503, description = "The database could not be reached.", body = ErrorBody),
    )
)]
pub(crate) async fn weakness(
    State(state): State<AppState>,
    caller: Caller,
    Path(key): Path<String>,
    Query(q): Query<WeaknessQuery>,
) -> Result<Json<Value>, ApiError> {
    let who = person(&caller)?;
    let category = Category::from_key(&key).ok_or_else(|| {
        ApiError::NotFound(format!("The coach has no category called \"{key}\"."))
    })?;
    let opponent = opponent_filter(&q)?;
    let Some((all, now)) = assessment(&state, &who.subject).await? else {
        return Ok(Json(json!({
            "enabled": false,
            "reason": "The coach is switched off, or this server keeps everything in memory, where its worker cannot see the games.",
        })));
    };
    let store = state.coach.as_ref().expect("assessment found a store");
    let since = now - Duration::days(weakness::HORIZON_DAYS);
    let mut out = Vec::new();
    for w in all
        .iter()
        .filter(|w| w.category == category && opponent.is_none_or(|o| w.opponent == o))
    {
        let examples = store
            .examples(
                &who.subject,
                category,
                w.opponent,
                ANALYSIS_VERSION,
                since,
                5,
            )
            .await
            .map_err(|e| ApiError::Storage(e.to_string()))?;
        let mut v = weakness_json(w);
        v["examples"] = examples
            .iter()
            .map(|e| {
                json!({
                    "kind": e.source_kind.to_ascii_lowercase(),
                    "id": e.source_id,
                    "ply": e.ply,
                    "san": e.san,
                    "bestSan": e.best_san,
                    "grade": e.grade,
                    "cpLoss": e.cp_loss,
                    "playedAt": at(e.played_at),
                })
            })
            .collect();
        out.push(v);
    }
    Ok(Json(json!({
        "enabled": true,
        "asOf": at(now),
        "category": category.key(),
        "title": category.title(),
        "definition": category.definition(),
        "method": method(),
        "byOpponent": out,
    })))
}

// ------------------------------------------------------------------------------------------------ style, overview

fn interval_json(i: Option<(f64, f64)>) -> Value {
    i.map_or(
        Value::Null,
        |(lo, hi)| json!({ "low": round(lo), "high": round(hi) }),
    )
}

fn style_json(s: &coach::style::Style) -> Value {
    let record =
        |r: &coach::style::Record| json!({ "wins": r.wins, "draws": r.draws, "losses": r.losses });
    json!({
        "opponent": s.opponent.key(),
        "games": s.games,
        "asWhite": record(&s.as_white),
        "asBlack": record(&s.as_black),
        "metrics": s.metrics.iter().map(|m| {
            let (title, definition) = coach::style::definition(m.key).unwrap_or((m.key, ""));
            json!({
                "key": m.key,
                "title": title,
                "definition": definition,
                "n": m.n,
                "value": m.value.map(round),
                "interval": interval_json(m.interval),
                "enough": m.value.is_some(),
            })
        }).collect::<Vec<_>>(),
        "openingAsWhite": s.opening_as_white.iter().take(8).map(|t| json!({ "move": t.label, "games": t.count })).collect::<Vec<_>>(),
        "openingAsBlack": s.opening_as_black.iter().take(8).map(|t| json!({ "move": t.label, "games": t.count })).collect::<Vec<_>>(),
    })
}

async fn styles(
    state: &AppState,
    subject: &str,
) -> Result<Option<(Vec<coach::style::Style>, NaiveDateTime)>, ApiError> {
    if !state.coach_config.enabled {
        return Ok(None);
    }
    let Some(store) = state.coach.as_ref() else {
        return Ok(None);
    };
    let now = Utc::now().naive_utc();
    let rows = store
        .styles_of(
            subject,
            ANALYSIS_VERSION,
            now - Duration::days(weakness::HORIZON_DAYS),
        )
        .await
        .map_err(|e| ApiError::Storage(e.to_string()))?;
    Ok(Some((coach::style::assess(&rows, now), now)))
}

fn off() -> Json<Value> {
    Json(json!({
        "enabled": false,
        "reason": "The coach is switched off, or this server keeps everything in memory, where its worker cannot see the games.",
    }))
}

#[utoipa::path(
    get, path = "/api/v1/coach/style", tag = "Coach", security(("bearer" = [])),
    summary = "How you play",
    description = "Descriptive statistics over your finished games of the last 90 days, one block per kind of opponent (people, and the computer at each strength, never mixed): points as White and as Black, converting a won position, saving a lost one, mistakes in sharp (capture or check) compared with quiet positions, when the queens come off, captures, castling, game length, accuracy, time per move, and your first moves. Every metric carries `n` (the games or moves it rests on), an interval where one makes sense and its definition. Under 10 games a metric has no `value`, only `n`. These describe; none says you should play differently. There is no single \"aggression\" figure, on purpose.",
    params(("opponent" = Option<String>, Query, description = "Only games against this kind of opponent: HUMAN, BOT_EASY, BOT_MID, BOT_HARD or BOT.")),
    responses(
        (status = 200, description = "The style, per opponent type."),
        (status = 400, description = "An unknown opponent.", body = ErrorBody),
        (status = 401, description = "Not signed in.", body = ErrorBody),
        (status = 409, description = "The server runs with sign-in off.", body = ErrorBody),
        (status = 503, description = "The database could not be reached.", body = ErrorBody),
    )
)]
pub(crate) async fn style(
    State(state): State<AppState>,
    caller: Caller,
    Query(q): Query<WeaknessQuery>,
) -> Result<Json<Value>, ApiError> {
    let who = person(&caller)?;
    let opponent = opponent_filter(&q)?;
    let Some((all, now)) = styles(&state, &who.subject).await? else {
        return Ok(off());
    };
    Ok(Json(json!({
        "enabled": true,
        "asOf": at(now),
        "horizonDays": weakness::HORIZON_DAYS,
        "minimumGames": coach::style::MIN_SAMPLE,
        "byOpponent": all.iter().filter(|s| opponent.is_none_or(|o| s.opponent == o)).map(style_json).collect::<Vec<_>>(),
    })))
}

#[utoipa::path(
    get, path = "/api/v1/coach/metrics", tag = "Coach", security(("bearer" = [])),
    summary = "What every number on the dashboard means",
    description = "The definition of each style metric (who is counted and the formula), the minimum number of games before a value is shown, and how weaknesses are decided.",
    responses((status = 200, description = "The definitions."), (status = 401, description = "Not signed in.", body = ErrorBody))
)]
pub(crate) async fn metrics() -> Json<Value> {
    Json(json!({
        "minimumGames": coach::style::MIN_SAMPLE,
        "horizonDays": weakness::HORIZON_DAYS,
        "style": coach::style::KEYS.iter().filter_map(|k| coach::style::definition(k).map(|(title, definition)| json!({
            "key": k, "title": title, "definition": definition,
        }))).collect::<Vec<_>>(),
        "weaknesses": method(),
        "intervals": "Shares use the Wilson 95% interval. Means use mean plus or minus 1.96 standard errors. A difference uses the Wald interval. All are approximate for small samples, which is why nothing is shown under the minimum.",
        "notRecorded": "Colour, time control and opening names are not used as contexts: the coach has no opening table, so openings are your own first moves, counted.",
    }))
}

/// The accuracy rate of one window, taken from the counts of the 90-day figure and the last 30 days.
fn earlier_window(w: &Weakness) -> Window {
    let opportunities = w
        .last_90
        .opportunities
        .saturating_sub(w.last_30.opportunities);
    let failures = w.last_90.failures.saturating_sub(w.last_30.failures);
    Window {
        opportunities,
        failures,
        rate: (opportunities > 0).then(|| f64::from(failures) / f64::from(opportunities)),
        interval: coach::stats::wilson(failures, opportunities),
    }
}

#[utoipa::path(
    get, path = "/api/v1/coach/overview", tag = "Coach", security(("bearer" = [])),
    summary = "The dashboard in one call",
    description = "How many of your games the coach has looked at; your move accuracy by kind of opponent (the share of moves that gave away at least 50 centipawns and 2 points of winning chances, with its interval, for the last 30 days and the 60 before, and whether the two are clearly different); the weaknesses that cost you most per game; what is improving or resolved; and your strengths. **Strengths** are listed only when the reference is other people's rate and your interval lies wholly below it: while the reference is the unmeasured placeholder, nothing is called a strength. `style` is the same as `GET /coach/style`.",
    responses(
        (status = 200, description = "The overview."),
        (status = 401, description = "Not signed in.", body = ErrorBody),
        (status = 409, description = "The server runs with sign-in off.", body = ErrorBody),
        (status = 503, description = "The database could not be reached.", body = ErrorBody),
    )
)]
pub(crate) async fn overview(
    State(state): State<AppState>,
    caller: Caller,
) -> Result<Json<Value>, ApiError> {
    let who = person(&caller)?;
    let Some((all, now)) = assessment(&state, &who.subject).await? else {
        return Ok(off());
    };
    let store = state.coach.as_ref().expect("assessment found a store");
    let status = store
        .status_of(&discovery(&state, now), &who.subject)
        .await
        .map_err(|e| ApiError::Storage(e.to_string()))?;
    let style = styles(&state, &who.subject)
        .await?
        .map(|(s, _)| s)
        .unwrap_or_default();
    let accuracy: Vec<Value> = all
        .iter()
        .filter(|w| w.category == Category::Accuracy)
        .map(|w| {
            let (recent, earlier) = (w.last_30, earlier_window(w));
            let different = match (recent.interval, earlier.interval) {
                (Some(r), Some(e)) if recent.enough_for_trend() && earlier.enough_for_trend() => {
                    Some(r.1 < e.0 || e.1 < r.0)
                }
                _ => None,
            };
            json!({
                "opponent": w.opponent.key(),
                "moves": w.opportunities,
                "games": w.games,
                "mistakeRate": w.rate.map(round),
                "interval": interval_json(w.interval),
                "last30Days": window_json(&recent),
                "previous60Days": window_json(&earlier),
                "clearlyDifferent": different,
                "reference": { "rate": round(w.reference.rate), "provisional": w.reference.source == weakness::ReferenceSource::Provisional },
                "accuracyFigure": style.iter().find(|s| s.opponent == w.opponent)
                    .and_then(|s| s.metrics.iter().find(|m| m.key == "accuracy"))
                    .and_then(|m| m.value).map(round),
            })
        })
        .collect();
    let top: Vec<Value> = all
        .iter()
        .filter(|w| w.state.is_weakness() && w.state != WeaknessState::Improving)
        .take(3)
        .map(weakness_json)
        .collect();
    let better: Vec<Value> = all
        .iter()
        .filter(|w| matches!(w.state, WeaknessState::Improving | WeaknessState::Resolved))
        .map(weakness_json)
        .collect();
    let strengths: Vec<Value> = all
        .iter()
        .filter(|w| {
            w.reference.source == weakness::ReferenceSource::Peers
                && w.opportunities >= weakness::MIN_OPPORTUNITIES
                && w.interval.is_some_and(|(_, hi)| hi < w.reference.rate)
        })
        .map(weakness_json)
        .collect();
    Ok(Json(json!({
        "enabled": true,
        "asOf": at(now),
        "games": { "analysed": status.analysed, "skipped": status.skipped, "waiting": status.waiting, "lastAnalysedAt": status.last_analysed_at.map(at) },
        "accuracy": accuracy,
        "topWeaknesses": top,
        "improving": better,
        "strengths": strengths,
        "strengthsNote": "Listed only against other people's rates, and not corrected for how many categories were looked at.",
        "style": style.iter().map(style_json).collect::<Vec<_>>(),
        "method": method(),
    })))
}

// ------------------------------------------------------------------------------------------------ imported games

/// What a person sends to import games.
#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ImportRequest {
    /// The text of a PGN file: one game or several.
    pub pgn: Option<String>,
    /// The name you played under, as the PGN's `White` and `Black` tags spell it (case does not matter). Games in which it is on
    /// neither side are refused. Send this or `asColor`.
    #[schema(example = "kabilan")]
    pub as_name: Option<String>,
    /// Or: every game in the file was played as `white` or `black`.
    #[schema(example = "white")]
    pub as_color: Option<String>,
}

impl crate::dto::Validate for ImportRequest {
    fn validate(&self) -> Vec<String> {
        let mut out = Vec::new();
        if self.pgn.as_deref().is_none_or(|v| v.trim().is_empty()) {
            out.push("pgn: must not be blank".to_string());
        }
        match (self.as_name.as_deref(), self.as_color.as_deref()) {
            (None, None) => {
                out.push("asName: say which player you were, by `asName` or `asColor`".into())
            }
            (Some(_), Some(_)) => out.push("asName: send `asName` or `asColor`, not both".into()),
            (Some(n), None) => {
                if n.trim().is_empty() {
                    out.push("asName: must not be blank".into());
                } else if n.chars().count() > 100 {
                    out.push("asName: must be at most 100 characters".into());
                }
            }
            (None, Some(c)) => {
                if !matches!(c.to_ascii_lowercase().as_str(), "white" | "black") {
                    out.push("asColor: must be `white` or `black`".into());
                }
            }
        }
        out
    }
}

/// The store the import routes need, or why there is none.
pub(crate) fn import_store(
    state: &AppState,
) -> Result<&std::sync::Arc<dyn coach::CoachStore>, ApiError> {
    if !state.coach_config.enabled {
        return Err(ApiError::Conflict(
            "The coach is switched off on this server (CHESS_COACH_ENABLED).".into(),
        ));
    }
    state.coach.as_ref().ok_or_else(|| {
        ApiError::Conflict(
            "Importing needs the database: the coach's worker is a second process and cannot see games kept in this server's memory.".into(),
        )
    })
}

fn outcome_for(result: chess_core::Outcome, white: bool) -> &'static str {
    use chess_core::Outcome::*;
    match (result, white) {
        (Draw, _) => "draw",
        (WhiteWin, true) | (BlackWin, false) => "win",
        _ => "loss",
    }
}

#[utoipa::path(
    post, path = "/api/v1/coach/imports", tag = "Coach", security(("bearer" = [])),
    summary = "Import your own games from a PGN file",
    description = "Brings games you played elsewhere to the coach, which analyses them like the games you play here. Send the PGN text and who you were: `asName` (matched, ignoring case, against each game's White and Black tags) or `asColor` for a file in which you were always one colour. Every move is replayed by the rules engine, so a game with an illegal or unreadable move is refused whole, with the reason. Also refused: a game that is not standard chess, has no result or no usable date, is dated in the future or longer ago than `importWindowDays`, or is shorter than 8 half moves. A game you already imported is reported as a duplicate and kept once. You may keep at most `limit` imported games. Nothing is analysed during this call; the worker does that, and `GET /coach/imports` shows how far it has got. Limits: about 1 MB of text and 50 games a call. **Imported games say nothing about thinking time, and the opponent is unknown**, so the coach counts them as their own kind of opponent and never mixes them with games against people or the computer. Your own account of when a game was played is taken at its word.",
    request_body = ImportRequest,
    responses(
        (status = 200, description = "One result per game of the file: `imported`, `duplicate` or `refused` (with `reason`), and how many you keep now."),
        (status = 401, description = "Not signed in.", body = ErrorBody),
        (status = 409, description = "The coach is off, the server runs with sign-in off or without a database.", body = ErrorBody),
        (status = 400, description = "The request or the file as a whole could not be accepted.", body = ErrorBody),
        (status = 503, description = "The database could not be reached.", body = ErrorBody),
    )
)]
pub(crate) async fn import(
    State(state): State<AppState>,
    caller: Caller,
    crate::error::ApiJson(request): crate::error::ApiJson<ImportRequest>,
) -> Result<Json<Value>, ApiError> {
    let who = person(&caller)?;
    let store = import_store(&state)?;
    let storage = |e: coach::StoreError| ApiError::Storage(e.to_string());
    let cfg = &state.coach_config;
    let now = Utc::now().naive_utc();
    let earliest = now - Duration::days(cfg.import_window_days.max(1));
    let who_was = match (request.as_name.as_deref(), request.as_color.as_deref()) {
        (Some(n), _) => coach::pgn::Who::Name(n.trim().to_string()),
        (_, Some(c)) if c.eq_ignore_ascii_case("white") => coach::pgn::Who::White,
        _ => coach::pgn::Who::Black,
    };
    let limits = coach::pgn::Limits {
        min_plies: cfg.min_plies as usize,
        // Leaves room for the JSON around the text inside the API's own body limit.
        max_bytes: 900_000,
        ..coach::pgn::Limits::default()
    };
    let games = coach::pgn::parse(
        request.pgn.as_deref().unwrap_or_default(),
        &limits,
        now,
        earliest,
    )
    .map_err(|e| ApiError::Validation(vec![format!("pgn: {e}")]))?;

    let (mut imported, mut duplicates, mut refused) = (0u32, 0u32, 0u32);
    let mut results = Vec::with_capacity(games.len());
    for (i, game) in games.into_iter().enumerate() {
        let number = i + 1;
        let refuse = |reason: String, refused: &mut u32| {
            *refused += 1;
            json!({ "game": number, "status": "refused", "reason": reason })
        };
        let game = match game {
            Ok(g) => g,
            Err(reason) => {
                results.push(refuse(reason, &mut refused));
                continue;
            }
        };
        let white = match coach::pgn::side_of(&game, &who_was) {
            Ok(w) => w,
            Err(reason) => {
                results.push(refuse(reason, &mut refused));
                continue;
            }
        };
        let id = uuid::Uuid::new_v4().to_string();
        let kept = coach::ports::ImportedGame {
            id: id.clone(),
            subject: who.subject.clone(),
            white,
            white_name: game.white.clone(),
            black_name: game.black.clone(),
            fingerprint: coach::pgn::fingerprint(&game.start_fen, &game.moves, white),
            start_fen: game.start_fen,
            moves: game.moves,
            result: game.result,
            played_at: game.played_at,
            imported_at: now,
        };
        let described = |status: &str| {
            json!({
                "game": number, "status": status, "white": game.white, "black": game.black,
                "yourSide": if white { "white" } else { "black" }, "playedAt": at(game.played_at),
            })
        };
        match store
            .save_import(&kept, cfg.import_max_games)
            .await
            .map_err(storage)?
        {
            coach::ports::ImportSaved::Saved => {
                imported += 1;
                let mut v = described("imported");
                v["id"] = json!(id);
                results.push(v);
            }
            coach::ports::ImportSaved::Duplicate => {
                duplicates += 1;
                results.push(described("duplicate"));
            }
            coach::ports::ImportSaved::QuotaFull => {
                refused += 1;
                let mut v = described("refused");
                v["reason"] = json!(format!(
                    "You already keep {} imported games, the most there is room for. Delete some first.",
                    cfg.import_max_games
                ));
                results.push(v);
            }
        }
    }
    let kept = store
        .list_imports(&who.subject, ANALYSIS_VERSION, cfg.import_max_games)
        .await
        .map_err(storage)?
        .len();
    Ok(Json(json!({
        "imported": imported,
        "duplicates": duplicates,
        "refused": refused,
        "kept": kept,
        "limit": cfg.import_max_games,
        "importWindowDays": cfg.import_window_days,
        "results": results,
    })))
}

#[utoipa::path(
    get, path = "/api/v1/coach/imports", tag = "Coach", security(("bearer" = [])),
    summary = "The games you imported, and how far the coach has got with each",
    description = "Newest first. `status` is `WAITING` (the worker has not looked at it yet), `ANALYSED` or `SKIPPED` (with `reason`: too short to say anything, or could not be read).",
    responses(
        (status = 200, description = "The list."),
        (status = 401, description = "Not signed in.", body = ErrorBody),
        (status = 409, description = "The coach is off, the server runs with sign-in off or without a database.", body = ErrorBody),
        (status = 503, description = "The database could not be reached.", body = ErrorBody),
    )
)]
pub(crate) async fn imports(
    State(state): State<AppState>,
    caller: Caller,
) -> Result<Json<Value>, ApiError> {
    let who = person(&caller)?;
    let store = import_store(&state)?;
    let cfg = &state.coach_config;
    let list = store
        .list_imports(&who.subject, ANALYSIS_VERSION, cfg.import_max_games)
        .await
        .map_err(|e| ApiError::Storage(e.to_string()))?;
    Ok(Json(json!({
        "limit": cfg.import_max_games,
        "importWindowDays": cfg.import_window_days,
        "games": list.iter().map(|i| json!({
            "id": i.id,
            "white": i.white_name,
            "black": i.black_name,
            "yourSide": if i.white { "white" } else { "black" },
            "result": outcome_for(i.result, i.white),
            "plies": i.plies,
            "playedAt": at(i.played_at),
            "importedAt": at(i.imported_at),
            "status": i.status,
            "reason": i.reason,
        })).collect::<Vec<_>>(),
    })))
}

#[utoipa::path(
    delete, path = "/api/v1/coach/imports/{id}", tag = "Coach", security(("bearer" = [])),
    summary = "Delete an imported game",
    description = "Removes the game and everything the coach made from it: its analysis, findings and the counts it added to your statistics. The statistics then no longer include it. Only your own imported games can be deleted; for anyone else's, and for one already gone, the answer is 404.",
    params(("id" = String, Path, description = "The id from the list.")),
    responses(
        (status = 200, description = "Deleted."),
        (status = 401, description = "Not signed in.", body = ErrorBody),
        (status = 404, description = "You have no such imported game.", body = ErrorBody),
        (status = 409, description = "The coach is off, the server runs with sign-in off or without a database.", body = ErrorBody),
        (status = 503, description = "The database could not be reached.", body = ErrorBody),
    )
)]
pub(crate) async fn delete_import(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let who = person(&caller)?;
    let store = import_store(&state)?;
    let gone = store
        .delete_import(&who.subject, &id)
        .await
        .map_err(|e| ApiError::Storage(e.to_string()))?;
    if !gone {
        return Err(ApiError::NotFound(
            "You have no imported game with that id.".into(),
        ));
    }
    Ok(Json(json!({ "deleted": id })))
}
