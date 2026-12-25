//! Every failure becomes the one error body: `{status, message, reasons}` (plus `legalMoves` on a rejected move).

use axum::Json;
use axum::extract::{FromRequest, Request};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use chess_core::ChessError;
use engine::EngineError;
use serde::de::DeserializeOwned;

use crate::auth::AuthError;
use crate::dto::{ErrorBody, Validate};

#[derive(Debug)]
pub enum ApiError {
    /// 404: no game with this id.
    NotFound(String),
    /// A rules problem: a bad FEN or setup (400), an illegal move (400, with the legal moves), an illegal position (422).
    Chess(ChessError),
    /// The engine is down (503), busy (503 with Retry-After), or was asked something it cannot do.
    Engine(EngineError),
    /// 409: the game is over, it is not your turn, or this action is for the other mode.
    Conflict(String),
    /// 502: Stockfish answered with something unusable.
    EngineReply(String),
    /// 400: the body was read but is not valid. One reason per problem.
    Validation(Vec<String>),
    /// 400: the body could not be read as JSON of the right shape.
    Unreadable(String),
    /// 404: no such route.
    NoRoute(String),
    /// 405.
    MethodNotAllowed(String),
    /// 500.
    Internal(String),
    /// 401: no token, or one that is not good. 503 when the sign-in service could not be asked
    /// ([`AuthError::Unavailable`]): that says nothing about the token, so the person is not told to sign in again.
    Unauthorized(AuthError),
    /// 503: the database could not be reached. The detail is logged, not shown.
    Storage(String),
}

impl ApiError {
    pub fn not_found(id: &str) -> ApiError {
        ApiError::NotFound(format!(
            "There is no game with id '{id}'. Games are kept in memory and are cleared when the server restarts."
        ))
    }

    pub fn conflict(message: impl Into<String>) -> ApiError {
        ApiError::Conflict(message.into())
    }
}

impl From<crate::store::StoreError> for ApiError {
    fn from(e: crate::store::StoreError) -> Self {
        match e {
            crate::store::StoreError::Conflict => ApiError::Conflict(
                "This was changed from somewhere else a moment ago. Reload it and try again."
                    .into(),
            ),
            other => ApiError::Storage(other.to_string()),
        }
    }
}

impl From<ChessError> for ApiError {
    fn from(e: ChessError) -> Self {
        ApiError::Chess(e)
    }
}

impl From<EngineError> for ApiError {
    fn from(e: EngineError) -> Self {
        ApiError::Engine(e)
    }
}

fn body(status: StatusCode, message: impl Into<String>, reasons: Vec<String>) -> ErrorBody {
    ErrorBody {
        status: status.as_u16(),
        message: message.into(),
        reasons,
        legal_moves: None,
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let mut retry_after = None;
        let (status, error) = match self {
            ApiError::NotFound(message) => (
                StatusCode::NOT_FOUND,
                body(StatusCode::NOT_FOUND, message, vec![]),
            ),
            ApiError::Chess(ChessError::IllegalMove {
                message,
                legal_moves,
                ..
            }) => (
                StatusCode::BAD_REQUEST,
                ErrorBody {
                    status: 400,
                    reasons: vec![message.clone()],
                    message,
                    legal_moves: Some(legal_moves),
                },
            ),
            ApiError::Chess(e @ (ChessError::InvalidFen(_) | ChessError::InvalidSetup(_))) => {
                let message = e.to_string();
                (
                    StatusCode::BAD_REQUEST,
                    body(StatusCode::BAD_REQUEST, message.clone(), vec![message]),
                )
            }
            ApiError::Chess(ChessError::IllegalPosition { reasons }) => (
                StatusCode::UNPROCESSABLE_ENTITY,
                body(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "The position is not legal, so this action cannot run.",
                    reasons,
                ),
            ),
            ApiError::Conflict(message) => (
                StatusCode::CONFLICT,
                body(StatusCode::CONFLICT, message, vec![]),
            ),
            ApiError::Engine(EngineError::Busy {
                message,
                retry_after_secs,
            }) => {
                retry_after = Some(retry_after_secs);
                (
                    StatusCode::SERVICE_UNAVAILABLE,
                    body(StatusCode::SERVICE_UNAVAILABLE, message, vec![]),
                )
            }
            ApiError::Engine(EngineError::Invalid(message)) => {
                tracing::error!("The engine was given an invalid request: {message}");
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    body(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "Unexpected server error.",
                        vec![],
                    ),
                )
            }
            ApiError::Engine(e) => (
                StatusCode::SERVICE_UNAVAILABLE,
                body(StatusCode::SERVICE_UNAVAILABLE, e.to_string(), vec![]),
            ),
            ApiError::EngineReply(message) => {
                tracing::error!("Engine gave an unusable answer: {message}");
                (
                    StatusCode::BAD_GATEWAY,
                    body(StatusCode::BAD_GATEWAY, message, vec![]),
                )
            }
            ApiError::Validation(reasons) => (
                StatusCode::BAD_REQUEST,
                body(
                    StatusCode::BAD_REQUEST,
                    "The request body is not valid.",
                    reasons,
                ),
            ),
            ApiError::Unreadable(detail) => (
                StatusCode::BAD_REQUEST,
                body(
                    StatusCode::BAD_REQUEST,
                    "The request body could not be read.",
                    vec![detail],
                ),
            ),
            ApiError::NoRoute(path) => (
                StatusCode::NOT_FOUND,
                body(
                    StatusCode::NOT_FOUND,
                    format!("There is no route {path}."),
                    vec![],
                ),
            ),
            ApiError::MethodNotAllowed(message) => (
                StatusCode::METHOD_NOT_ALLOWED,
                body(StatusCode::METHOD_NOT_ALLOWED, message, vec![]),
            ),
            ApiError::Unauthorized(error @ AuthError::Unavailable(_)) => {
                retry_after = Some(5);
                (
                    StatusCode::SERVICE_UNAVAILABLE,
                    body(StatusCode::SERVICE_UNAVAILABLE, error.message(), vec![]),
                )
            }
            ApiError::Unauthorized(error) => (
                StatusCode::UNAUTHORIZED,
                body(StatusCode::UNAUTHORIZED, error.message(), vec![]),
            ),
            ApiError::Storage(detail) => {
                tracing::error!("The database failed a request: {detail}");
                retry_after = Some(5);
                (
                    StatusCode::SERVICE_UNAVAILABLE,
                    body(
                        StatusCode::SERVICE_UNAVAILABLE,
                        "The database is not available right now. Nothing was lost. Try again in a few seconds.",
                        vec![],
                    ),
                )
            }
            ApiError::Internal(detail) => {
                tracing::error!("Unexpected failure: {detail}");
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    body(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "Unexpected server error.",
                        vec![],
                    ),
                )
            }
        };
        let mut response = (status, Json(error)).into_response();
        if status == StatusCode::UNAUTHORIZED {
            response
                .headers_mut()
                .insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
        }
        if let Some(seconds) = retry_after {
            response.headers_mut().insert(
                header::RETRY_AFTER,
                HeaderValue::from_str(&seconds.to_string())
                    .expect("digits are a valid header value"),
            );
        }
        response
    }
}

/// The largest request body the API reads.
const MAX_BODY_BYTES: usize = 1024 * 1024;

/// A JSON body that must be there. Reads it whatever the `Content-Type`, rejects unknown fields (the types ask for
/// that), then validates it. Every failure is the usual error body.
pub struct ApiJson<T>(pub T);

impl<S, T> FromRequest<S> for ApiJson<T>
where
    S: Send + Sync,
    T: DeserializeOwned + Validate,
{
    type Rejection = ApiError;

    async fn from_request(req: Request, _state: &S) -> Result<Self, ApiError> {
        let bytes = read_body(req).await?;
        if bytes.iter().all(u8::is_ascii_whitespace) {
            return Err(ApiError::Unreadable(
                "Required request body is missing".into(),
            ));
        }
        parse_and_validate(&bytes).map(ApiJson)
    }
}

/// A JSON body that may be left out. An empty body means "all defaults".
pub struct OptionalApiJson<T>(pub Option<T>);

impl<S, T> FromRequest<S> for OptionalApiJson<T>
where
    S: Send + Sync,
    T: DeserializeOwned + Validate,
{
    type Rejection = ApiError;

    async fn from_request(req: Request, _state: &S) -> Result<Self, ApiError> {
        let bytes = read_body(req).await?;
        if bytes.iter().all(u8::is_ascii_whitespace) {
            return Ok(OptionalApiJson(None));
        }
        parse_and_validate(&bytes).map(|v| OptionalApiJson(Some(v)))
    }
}

async fn read_body(req: Request) -> Result<axum::body::Bytes, ApiError> {
    axum::body::to_bytes(req.into_body(), MAX_BODY_BYTES)
        .await
        .map_err(|e| ApiError::Unreadable(format!("The request body could not be received: {e}")))
}

fn parse_and_validate<T: DeserializeOwned + Validate>(bytes: &[u8]) -> Result<T, ApiError> {
    let value: T = serde_json::from_slice(bytes).map_err(|e| {
        let detail = e.to_string();
        ApiError::Unreadable(
            detail
                .lines()
                .next()
                .unwrap_or("Malformed JSON.")
                .to_string(),
        )
    })?;
    let reasons = value.validate();
    if reasons.is_empty() {
        Ok(value)
    } else {
        Err(ApiError::Validation(reasons))
    }
}
