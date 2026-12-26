//! The HTTP side of two-player matches: making one, joining, looking, getting a ticket for the WebSocket, and opening a
//! finished match on an analysis board. What happens during a match goes over the WebSocket, see [`crate::live`].
//!
//! All of these need a signed-in person. A match is between two accounts, so with sign-in off there is nobody to seat.

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::http::header::LOCATION;
use axum::response::{IntoResponse, Response};
use chess_core::{ChessError, Color};
use tokio::time::Instant;

use crate::auth::{Caller, Principal};
use crate::dto::{ErrorBody, GameView};
use crate::error::{ApiError, ApiJson};
use crate::match_dto::{CreateMatchRequest, MatchColorDto, MatchView, TicketView};
use crate::matches::{MatchError, MatchHandle, MatchStatus, TimeControl};
use crate::routes::AppState;

impl From<MatchError> for ApiError {
    fn from(e: MatchError) -> ApiError {
        match e {
            MatchError::NotAPlayer => ApiError::NotFound("There is no such match for you.".into()),
            MatchError::Illegal {
                message,
                legal_moves,
            } => ApiError::Chess(ChessError::IllegalMove {
                uci: String::new(),
                message,
                legal_moves,
            }),
            MatchError::Internal(why) => ApiError::Internal(why),
            other => ApiError::Conflict(other.message()),
        }
    }
}

/// The person making the request. Matches have no meaning without one.
fn person(caller: &Caller) -> Result<&Principal, ApiError> {
    caller.0.as_ref().ok_or_else(|| {
        ApiError::Conflict(
            "Two-player matches need sign-in, and this server is running with sign-in off. Start it with CHESS_AUTH set (see the README).".into(),
        )
    })
}

fn not_found(id: &str) -> ApiError {
    ApiError::NotFound(format!("There is no match with id '{id}' for you."))
}

/// The match, if the person is one of its players. A match that exists but is someone else's is reported as missing, so
/// ids cannot be used to find out who is playing.
async fn find_mine(state: &AppState, id: &str, who: &Principal) -> Result<MatchHandle, ApiError> {
    state
        .matches
        .find(id)
        .await?
        .filter(|h| h.snapshot().color_of(&who.subject).is_some())
        .ok_or_else(|| not_found(id))
}

fn view_for(handle: &MatchHandle, who: &Principal) -> Result<MatchView, ApiError> {
    let snapshot = handle.snapshot();
    let me = snapshot
        .color_of(&who.subject)
        .ok_or_else(|| not_found(&snapshot.id))?;
    Ok(MatchView::of(&snapshot, me, Instant::now()))
}

#[utoipa::path(
    post, path = "/api/v1/matches", tag = "Matches", security(("bearer" = [])),
    summary = "Make a match to play against a friend",
    description = "Seats you and waits. Send the match id (or a link with it) to your friend, who joins with POST /matches/{id}/join. Leave out timeControl for an untimed match. With a time control, the clocks start once both players have moved. After that, moves and the rest of the match go over the WebSocket: ask for a ticket with POST /matches/{id}/ticket.",
    request_body = CreateMatchRequest,
    responses(
        (status = 201, description = "The new match, waiting for a second player.", body = MatchView),
        (status = 400, description = "A time control outside what this server allows.", body = ErrorBody),
        (status = 401, description = "Not signed in.", body = ErrorBody),
        (status = 409, description = "The server runs with sign-in off.", body = ErrorBody),
    )
)]
pub(crate) async fn create_match(
    State(state): State<AppState>,
    caller: Caller,
    ApiJson(request): ApiJson<CreateMatchRequest>,
) -> Result<Response, ApiError> {
    let who = person(&caller)?;
    let limits = &state.match_limits;

    let time_control = match request.time_control {
        None => None,
        Some(t) => {
            let initial = t.initial_seconds.expect("validated");
            let increment = t.increment_seconds.unwrap_or(0);
            let mut reasons = Vec::new();
            let (min, max) = (
                i64::from(limits.min_initial_seconds),
                i64::from(limits.max_initial_seconds),
            );
            if !(min..=max).contains(&initial) {
                reasons.push(format!(
                    "timeControl.initialSeconds: must be between {min} and {max}"
                ));
            }
            let max_increment = i64::from(limits.max_increment_seconds);
            if !(0..=max_increment).contains(&increment) {
                reasons.push(format!(
                    "timeControl.incrementSeconds: must be between 0 and {max_increment}"
                ));
            }
            if !reasons.is_empty() {
                return Err(ApiError::Validation(reasons));
            }
            Some(TimeControl {
                initial_ms: initial as u64 * 1000,
                increment_ms: increment as u64 * 1000,
            })
        }
    };
    let color = match request.color.unwrap_or(MatchColorDto::Random) {
        MatchColorDto::White => Some(Color::White),
        MatchColorDto::Black => Some(Color::Black),
        MatchColorDto::Random => None,
    };

    let handle = state.matches.create(who, color, time_control);
    let view = view_for(&handle, who)?;
    let location = format!("/api/v1/matches/{}", view.id);
    tracing::info!("match created id={} by={}", view.id, who.subject);
    Ok((StatusCode::CREATED, [(LOCATION, location)], Json(view)).into_response())
}

#[utoipa::path(
    post, path = "/api/v1/matches/{id}/join", tag = "Matches", security(("bearer" = [])),
    summary = "Join a match",
    description = "Takes the free seat, and the match begins. Safe to repeat: someone who is already in the match gets it back unchanged.",
    params(("id" = String, Path, description = "The match id.")),
    responses(
        (status = 200, body = MatchView),
        (status = 401, description = "Not signed in.", body = ErrorBody),
        (status = 404, description = "No such match.", body = ErrorBody),
        (status = 409, description = "The match already has two players, or is over.", body = ErrorBody),
    )
)]
pub(crate) async fn join_match(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
) -> Result<Json<MatchView>, ApiError> {
    let who = person(&caller)?;
    let handle = state
        .matches
        .find(&id)
        .await?
        .ok_or_else(|| not_found(&id))?;
    handle.join(who.clone()).await?;
    tracing::info!("match joined id={id} by={}", who.subject);
    Ok(Json(view_for(&handle, who)?))
}

#[utoipa::path(
    get, path = "/api/v1/matches/{id}", tag = "Matches", security(("bearer" = [])),
    summary = "Get a match",
    description = "The match as you see it. Only its players can read it. The clocks are the server's, at the moment of the answer.",
    params(("id" = String, Path, description = "The match id.")),
    responses(
        (status = 200, body = MatchView),
        (status = 404, description = "No such match, or you are not in it.", body = ErrorBody),
    )
)]
pub(crate) async fn get_match(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
) -> Result<Json<MatchView>, ApiError> {
    let who = person(&caller)?;
    Ok(Json(view_for(&find_mine(&state, &id, who).await?, who)?))
}

#[utoipa::path(
    post, path = "/api/v1/matches/{id}/ticket", tag = "Matches", security(("bearer" = [])),
    summary = "Get a one-use ticket to open the match's WebSocket",
    description = "Open wss://host/api/v1/matches/{id}/live?ticket=… within the time given. A ticket works once. Clients that can set headers may skip the ticket and send the bearer token on the WebSocket request instead.",
    params(("id" = String, Path, description = "The match id.")),
    responses(
        (status = 200, body = TicketView),
        (status = 404, description = "No such match, or you are not in it.", body = ErrorBody),
    )
)]
pub(crate) async fn match_ticket(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
) -> Result<Json<TicketView>, ApiError> {
    let who = person(&caller)?;
    find_mine(&state, &id, who).await?;
    Ok(Json(TicketView {
        ticket: state.tickets.issue(&who.subject, &id).await?,
        expires_in_seconds: state.tickets.lifetime().as_secs(),
    }))
}

#[utoipa::path(
    post, path = "/api/v1/matches/{id}/review", tag = "Matches", security(("bearer" = [])),
    summary = "Analyse a finished match",
    description = "Makes a board of your own (a SANDBOX game) holding the moves of the match, and starts the automatic review of every move, as for any game. Each player gets their own board. The match itself does not change. The board is returned like any game.",
    params(("id" = String, Path, description = "The match id.")),
    responses(
        (status = 201, description = "The analysis board.", body = GameView),
        (status = 404, description = "No such match, or you are not in it.", body = ErrorBody),
        (status = 409, description = "The match is not finished. Analysis during a match would reveal the best move.", body = ErrorBody),
    )
)]
pub(crate) async fn review_match(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    let who = person(&caller)?;
    let handle = find_mine(&state, &id, who).await?;
    let snapshot = handle.snapshot();
    if snapshot.status != MatchStatus::Finished {
        return Err(ApiError::Conflict(
            "The match is not finished. You can analyse it when it is over: looking at engine moves during a match would be cheating.".into(),
        ));
    }
    let me = snapshot
        .color_of(&who.subject)
        .ok_or_else(|| not_found(&id))?;
    let game = state
        .games
        .create_analysis_board(
            &caller,
            me,
            snapshot.start_fen.clone(),
            snapshot.history.clone(),
            snapshot.fen.clone(),
            snapshot.result,
        )
        .await?;
    let view = GameView::of(&game);
    let location = format!("/api/v1/games/{}", view.id);
    Ok((StatusCode::CREATED, [(LOCATION, location)], Json(view)).into_response())
}
