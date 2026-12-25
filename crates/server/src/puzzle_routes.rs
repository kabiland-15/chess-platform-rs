//! The HTTP side of puzzles. They belong to the signed-in person who played the games, so like matches they need sign-in.

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use chrono::Utc;
use serde::Deserialize;

use crate::auth::{Caller, Principal};
use crate::dto::ErrorBody;
use crate::error::{ApiError, ApiJson};
use crate::puzzle_dto::{
    AttemptRequest, AttemptView, GiveUpView, PuzzleListView, PuzzleStatusView, PuzzleView,
    RevealView,
};
use crate::routes::AppState;

fn person(caller: &Caller) -> Result<&Principal, ApiError> {
    caller.0.as_ref().ok_or_else(|| {
        ApiError::Conflict(
            "Puzzles belong to a signed-in person, and this server is running with sign-in off. Start it with CHESS_AUTH set (see the README).".into(),
        )
    })
}

#[utoipa::path(
    get, path = "/api/v1/puzzles/status", tag = "Puzzles", security(("bearer" = [])),
    summary = "How many puzzles are waiting, and when the next ones come",
    description = "Puzzles are made once a day for each person, from the games they have played since the last run: wherever they played an inaccuracy, a mistake, a blunder, or missed a forced mate. `nextRunAfter` is the earliest the next run can start.",
    responses(
        (status = 200, body = PuzzleStatusView),
        (status = 401, description = "Not signed in.", body = ErrorBody),
    )
)]
pub(crate) async fn status(
    State(state): State<AppState>,
    caller: Caller,
) -> Result<Json<PuzzleStatusView>, ApiError> {
    let who = person(&caller)?;
    let summary = state.puzzles.summary(&who.subject).await?;
    Ok(Json(PuzzleStatusView::of(
        &summary,
        state.puzzles.config().per_day,
        state.puzzles.next_run_after(Utc::now().naive_utc()),
    )))
}

#[derive(Debug, Deserialize)]
pub(crate) struct ListQuery {
    status: Option<String>,
    limit: Option<u32>,
}

#[utoipa::path(
    get, path = "/api/v1/puzzles", tag = "Puzzles", security(("bearer" = [])),
    summary = "Your puzzles, newest first",
    params(
        ("status" = Option<String>, Query, description = "NEW, SOLVED or GAVE_UP. Leave out for all."),
        ("limit" = Option<u32>, Query, description = "How many, 1 to 200. Default 50."),
    ),
    responses(
        (status = 200, body = PuzzleListView),
        (status = 400, description = "An unknown status.", body = ErrorBody),
    )
)]
pub(crate) async fn list(
    State(state): State<AppState>,
    caller: Caller,
    Query(query): Query<ListQuery>,
) -> Result<Json<PuzzleListView>, ApiError> {
    let who = person(&caller)?;
    if let Some(s) = &query.status
        && !matches!(s.as_str(), "NEW" | "SOLVED" | "GAVE_UP")
    {
        return Err(ApiError::Validation(vec![
            "status: must be NEW, SOLVED or GAVE_UP".to_string(),
        ]));
    }
    let puzzles = state
        .puzzles
        .list(
            &who.subject,
            query.status.as_deref(),
            query.limit.unwrap_or(50),
        )
        .await?;
    Ok(Json(PuzzleListView::of(&puzzles)))
}

#[utoipa::path(
    get, path = "/api/v1/puzzles/next", tag = "Puzzles", security(("bearer" = [])),
    summary = "Your next puzzle",
    description = "The oldest unsolved puzzle; within a day, missed mates first, then the worst mistakes. 204 when there is nothing to solve.",
    responses(
        (status = 200, body = PuzzleView),
        (status = 204, description = "No unsolved puzzles."),
    )
)]
pub(crate) async fn next(
    State(state): State<AppState>,
    caller: Caller,
) -> Result<Response, ApiError> {
    let who = person(&caller)?;
    Ok(match state.puzzles.next(&who.subject).await? {
        Some(p) => Json(PuzzleView::of(&p)).into_response(),
        None => StatusCode::NO_CONTENT.into_response(),
    })
}

#[utoipa::path(
    get, path = "/api/v1/puzzles/{id}", tag = "Puzzles", security(("bearer" = [])), summary = "One puzzle",
    params(("id" = String, Path, description = "The puzzle id.")),
    responses(
        (status = 200, body = PuzzleView),
        (status = 404, description = "No such puzzle, or it is someone else's.", body = ErrorBody),
    )
)]
pub(crate) async fn get_puzzle(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
) -> Result<Json<PuzzleView>, ApiError> {
    let who = person(&caller)?;
    Ok(Json(PuzzleView::of(
        &state.puzzles.get(&who.subject, &id).await?,
    )))
}

#[utoipa::path(
    post, path = "/api/v1/puzzles/{id}/attempt", tag = "Puzzles", security(("bearer" = [])),
    summary = "Try a move",
    description = "Send the move as from-square and to-square, such as e2e4. The move must be legal in the puzzle's position (400 with the legal moves otherwise). If it is the engine's move, or as good, the puzzle is solved and the answer is returned. If not, the try is counted, and after two wrong tries the square of the piece to move is given.",
    params(("id" = String, Path, description = "The puzzle id.")),
    request_body = AttemptRequest,
    responses(
        (status = 200, body = AttemptView),
        (status = 400, description = "Not a legal move here.", body = ErrorBody),
        (status = 404, description = "No such puzzle, or it is someone else's.", body = ErrorBody),
        (status = 409, description = "The puzzle is already solved or given up.", body = ErrorBody),
    )
)]
pub(crate) async fn attempt(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    ApiJson(request): ApiJson<AttemptRequest>,
) -> Result<Json<AttemptView>, ApiError> {
    let who = person(&caller)?;
    let uci = request.uci.expect("validated");
    let (puzzle, solved) = state.puzzles.attempt(&who.subject, &id, &uci).await?;
    let view = PuzzleView::of(&puzzle);
    Ok(Json(AttemptView {
        correct: solved,
        attempts: puzzle.attempts,
        status: view.status,
        hint_from: view.hint_from,
        reveal: solved.then(|| RevealView::of(&puzzle)),
    }))
}

#[utoipa::path(
    post, path = "/api/v1/puzzles/{id}/give-up", tag = "Puzzles", security(("bearer" = [])),
    summary = "Give up and see the answer",
    params(("id" = String, Path, description = "The puzzle id.")),
    responses(
        (status = 200, body = GiveUpView),
        (status = 404, description = "No such puzzle, or it is someone else's.", body = ErrorBody),
        (status = 409, description = "The puzzle is already finished.", body = ErrorBody),
    )
)]
pub(crate) async fn give_up(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
) -> Result<Json<GiveUpView>, ApiError> {
    let who = person(&caller)?;
    let puzzle = state.puzzles.give_up(&who.subject, &id).await?;
    Ok(Json(GiveUpView {
        reveal: RevealView::of(&puzzle),
        puzzle: PuzzleView::of(&puzzle),
    }))
}
