//! The WebSocket of a match: how two players play it.
//!
//! One connection per browser tab. The server sends the whole match every time it changes (small, and a client that
//! missed a message needs nothing else to catch up), and the client sends what the player does. Nothing the client says
//! about time is believed: the clocks are the server's.
//!
//! ```text
//! server → client   {"type":"state","match":{…MatchView…}}
//!                   {"type":"error","code":"NOT_YOUR_TURN","message":"…","legalMoves":[…]}
//! client → server   {"type":"move","uci":"e2e4","ply":0}      ply = half moves played so far
//!                   {"type":"resign"} {"type":"offerDraw"} {"type":"acceptDraw"} {"type":"declineDraw"}
//!                   {"type":"abort"}  {"type":"claimAbandon"}
//! ```
//!
//! The server pings every `CHESS_MATCH_HEARTBEAT_SECONDS`. A connection that has said nothing (not even a pong) for three
//! times that is closed, which is how a player whose network has silently gone is noticed.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, Query, State};
use axum::http::HeaderMap;
use axum::response::Response;
use futures_util::stream::SplitSink;
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use tokio::time::Instant;
use uuid::Uuid;

use crate::auth::{AuthError, bearer_token};
use crate::dto::ErrorBody;
use crate::error::ApiError;
use crate::match_dto::MatchView;
use crate::matches::{Action, MatchError, MatchHandle};
use crate::routes::AppState;

/// The most a client may send in one message. The biggest real one is a move.
const MAX_MESSAGE_BYTES: usize = 4096;
/// A client that will not take a message in this long is dropped rather than waited for.
const SEND_TIMEOUT: Duration = Duration::from_secs(10);

// ---------------------------------------------------------------------- tickets

struct Ticket {
    subject: String,
    match_id: String,
    expires: Instant,
}

/// The one-use passes for opening a WebSocket. A ticket names the person and the match, works once, and expires.
pub struct TicketStore {
    lifetime: Duration,
    tickets: Mutex<HashMap<String, Ticket>>,
}

impl TicketStore {
    pub fn new(lifetime: Duration) -> TicketStore {
        TicketStore {
            lifetime,
            tickets: Mutex::new(HashMap::new()),
        }
    }

    pub fn lifetime(&self) -> Duration {
        self.lifetime
    }

    pub fn issue(&self, subject: &str, match_id: &str) -> String {
        // Two random ids side by side: 244 bits nobody can guess.
        let ticket = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
        let now = Instant::now();
        let mut tickets = self.tickets.lock().expect("tickets lock");
        tickets.retain(|_, t| t.expires > now);
        tickets.insert(
            ticket.clone(),
            Ticket {
                subject: subject.to_string(),
                match_id: match_id.to_string(),
                expires: now + self.lifetime,
            },
        );
        ticket
    }

    /// Spends a ticket. `Some(subject)` only if it exists, is for this match, and has not expired. A ticket that is
    /// presented for the wrong match is spent anyway: whoever has it should not get a second try.
    pub fn redeem(&self, ticket: &str, match_id: &str) -> Option<String> {
        let found = self.tickets.lock().expect("tickets lock").remove(ticket)?;
        (found.match_id == match_id && found.expires > Instant::now()).then_some(found.subject)
    }
}

// ---------------------------------------------------------------------- the messages

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "camelCase")]
enum ServerMessage<'a> {
    State {
        #[serde(rename = "match")]
        view: &'a MatchView,
    },
    Error {
        code: &'a str,
        message: String,
        #[serde(rename = "legalMoves", skip_serializing_if = "Option::is_none")]
        legal_moves: Option<Vec<String>>,
    },
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
enum ClientMessage {
    Move { uci: String, ply: usize },
    Resign,
    OfferDraw,
    AcceptDraw,
    DeclineDraw,
    Abort,
    ClaimAbandon,
}

impl From<ClientMessage> for Action {
    fn from(m: ClientMessage) -> Action {
        match m {
            ClientMessage::Move { uci, ply } => Action::Move { uci, ply },
            ClientMessage::Resign => Action::Resign,
            ClientMessage::OfferDraw => Action::OfferDraw,
            ClientMessage::AcceptDraw => Action::AcceptDraw,
            ClientMessage::DeclineDraw => Action::DeclineDraw,
            ClientMessage::Abort => Action::Abort,
            ClientMessage::ClaimAbandon => Action::ClaimAbandon,
        }
    }
}

// ---------------------------------------------------------------------- the endpoint

#[derive(Debug, Deserialize)]
pub(crate) struct LiveQuery {
    ticket: Option<String>,
}

#[utoipa::path(
    get, path = "/api/v1/matches/{id}/live", tag = "Matches", security((), ("bearer" = [])),
    summary = "The WebSocket of a match",
    description = "Upgrades to a WebSocket (a plain HTTP client cannot call this one). Identify yourself with `?ticket=` (from POST /matches/{id}/ticket, one use, a few seconds) or, if your client can set headers, with the bearer token.\n\nThe server sends `{\"type\":\"state\",\"match\":{…the match as it stands…}}` on connecting and after every change (a move, an offer, a clock running out, the opponent arriving or leaving), and `{\"type\":\"error\",\"code\",\"message\",\"legalMoves\"?}` when a request is refused.\n\nYou send: `{\"type\":\"move\",\"uci\":\"e2e4\",\"ply\":0}` (`ply` is how many half moves have been played, so a stale move is refused), `{\"type\":\"resign\"}`, `{\"type\":\"offerDraw\"}`, `{\"type\":\"acceptDraw\"}`, `{\"type\":\"declineDraw\"}`, `{\"type\":\"abort\"}` (before both have moved), `{\"type\":\"claimAbandon\"}` (when the state says canClaimAbandon).\n\nThe server pings regularly and closes a connection that has been silent for three times the interval. A player with no open connection is 'gone'; after the grace period the opponent may claim the win. Reconnect with a new ticket and the state is sent again.",
    params(
        ("id" = String, Path, description = "The match id."),
        ("ticket" = Option<String>, Query, description = "A one-use ticket from POST /matches/{id}/ticket."),
    ),
    responses(
        (status = 101, description = "Switching to WebSocket."),
        (status = 401, description = "No ticket or token, or one that is not good, used, or expired.", body = ErrorBody),
        (status = 403, description = "The request came from a page on another site.", body = ErrorBody),
        (status = 404, description = "No such match, or you are not in it.", body = ErrorBody),
    )
)]
/// Opens the WebSocket of a match. Who is asking comes from a one-use ticket in the address (what a browser can do) or
/// from a bearer token (what any other client can do). This is not behind the usual sign-in check, because a browser
/// cannot send the header that check reads.
pub(crate) async fn live(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(query): Query<LiveQuery>,
    headers: HeaderMap,
    upgrade: WebSocketUpgrade,
) -> Result<Response, ApiError> {
    let subject = match query.ticket {
        Some(ticket) => state.tickets.redeem(&ticket, &id).ok_or_else(|| {
            ApiError::Unauthorized(AuthError::Invalid(
                "the ticket is not valid, was already used, or has expired. Ask for a new one."
                    .into(),
            ))
        })?,
        None => {
            let token = bearer_token(&headers).ok_or(ApiError::Unauthorized(AuthError::Missing))?;
            if !state.auth.required() {
                return Err(ApiError::Unauthorized(AuthError::Missing));
            }
            state
                .auth
                .verifier
                .verify(token)
                .await
                .map_err(ApiError::Unauthorized)?
                .subject
        }
    };
    let handle = state
        .matches
        .find(&id)
        .await?
        .filter(|h| h.snapshot().color_of(&subject).is_some())
        .ok_or_else(|| ApiError::NotFound(format!("There is no match with id '{id}' for you.")))?;
    let heartbeat = Duration::from_secs(state.match_limits.heartbeat_seconds.max(1));
    Ok(upgrade
        .max_message_size(MAX_MESSAGE_BYTES)
        .on_upgrade(move |socket| serve(socket, handle, subject, heartbeat)))
}

type Sink = SplitSink<WebSocket, Message>;

async fn send(sink: &mut Sink, message: Message) -> bool {
    matches!(
        tokio::time::timeout(SEND_TIMEOUT, sink.send(message)).await,
        Ok(Ok(()))
    )
}

async fn send_json(sink: &mut Sink, message: &ServerMessage<'_>) -> bool {
    match serde_json::to_string(message) {
        Ok(text) => send(sink, Message::Text(text.into())).await,
        Err(_) => false,
    }
}

async fn send_error(
    sink: &mut Sink,
    code: &str,
    message: String,
    legal_moves: Option<Vec<String>>,
) -> bool {
    send_json(
        sink,
        &ServerMessage::Error {
            code,
            message,
            legal_moves,
        },
    )
    .await
}

/// Sends the match as it is now, from this player's side of the board.
async fn push_state(
    sink: &mut Sink,
    feed: &mut tokio::sync::watch::Receiver<std::sync::Arc<crate::matches::MatchSnapshot>>,
    subject: &str,
) -> bool {
    let snapshot = feed.borrow_and_update().clone();
    let Some(viewer) = snapshot.color_of(subject) else {
        return false;
    };
    let view = MatchView::of(&snapshot, viewer, Instant::now());
    send_json(sink, &ServerMessage::State { view: &view }).await
}

async fn serve(socket: WebSocket, handle: MatchHandle, subject: String, heartbeat: Duration) {
    // The guard tells the match this connection is over, however the loop below ends.
    let Ok(_attached) = handle.attach(&subject).await else {
        return;
    };
    let match_id = handle.snapshot().id.clone();
    logbook::access!(info, "ws", "OPEN match={match_id} user={subject}");

    let (mut sink, mut stream) = socket.split();
    let mut feed = handle.watch();
    let mut last_heard = Instant::now();
    let mut beat = tokio::time::interval(heartbeat);
    beat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    beat.tick().await;

    let why = 'session: {
        if !push_state(&mut sink, &mut feed, &subject).await {
            break 'session "could not send";
        }
        loop {
            tokio::select! {
                changed = feed.changed() => {
                    if changed.is_err() {
                        break 'session "match gone";
                    }
                    if !push_state(&mut sink, &mut feed, &subject).await {
                        break 'session "could not send";
                    }
                }
                incoming = stream.next() => {
                    let Some(Ok(message)) = incoming else {
                        break 'session "closed";
                    };
                    last_heard = Instant::now();
                    match message {
                        Message::Text(text) => {
                            if !handle_text(&mut sink, &handle, &subject, text.as_str()).await {
                                break 'session "could not send";
                            }
                        }
                        Message::Binary(_) => {
                            if !send_error(&mut sink, "BAD_MESSAGE", "Send text messages (JSON).".into(), None).await {
                                break 'session "could not send";
                            }
                        }
                        Message::Close(_) => break 'session "closed",
                        // The library answers pings. Hearing anything at all is what counts.
                        Message::Ping(_) | Message::Pong(_) => {}
                    }
                }
                _ = beat.tick() => {
                    if last_heard.elapsed() > heartbeat * 3 {
                        break 'session "silent";
                    }
                    if !send(&mut sink, Message::Ping(Bytes::new())).await {
                        break 'session "could not send";
                    }
                }
            }
        }
    };
    logbook::access!(info, "ws", "CLOSED match={match_id} user={subject} ({why})");
}

/// Carries out one message from the player. Returns false when the reply could not be sent, which ends the connection.
async fn handle_text(sink: &mut Sink, handle: &MatchHandle, subject: &str, text: &str) -> bool {
    let message: ClientMessage = match serde_json::from_str(text) {
        Ok(m) => m,
        Err(e) => {
            return send_error(
                sink,
                "BAD_MESSAGE",
                format!("That message was not understood: {e}"),
                None,
            )
            .await;
        }
    };
    match handle.act(subject, message.into()).await {
        // The new state reaches everybody (this player too) through the feed.
        Ok(()) => true,
        Err(error) => {
            let legal_moves = match &error {
                MatchError::Illegal { legal_moves, .. } => Some(legal_moves.clone()),
                _ => None,
            };
            send_error(sink, error.code(), error.message(), legal_moves).await
        }
    }
}
