//! Who is calling.
//!
//! This service does not log anyone in and keeps no passwords or sessions. People sign in with the separate IAM service,
//! which gives them a token, and the web board sends it as `Authorization: Bearer <token>`. All this service does is ask
//! a [`TokenVerifier`] "whose token is this?". The verifier is the one place that knows the IAM service's token format,
//! so nothing else knows what a token looks like.
//!
//! There are two verifiers: [`IamVerifier`], the real one (JWTs from the IAM service, checked by the `iam-client` crate
//! against the keys the IAM service publishes), and [`DevVerifier`], a fake for building and testing. See
//! [`crate::config::AuthMode`].

use std::convert::Infallible;
use std::sync::Arc;

use async_trait::async_trait;
use axum::extract::{FromRequestParts, Request, State};
use axum::http::HeaderMap;
use axum::http::header::AUTHORIZATION;
use axum::http::request::Parts;
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use iam_client::{IamClient, VerifyError};
use serde::Serialize;
use utoipa::ToSchema;

use crate::config::{AuthMode, IamSettings};
use crate::error::ApiError;

/// A signed-in person, as the IAM service says they are.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Principal {
    /// Who they are, for good: the IAM service's id for the person. Games belong to this.
    pub subject: String,
    /// What to call them on screen, if the token says.
    pub name: Option<String>,
}

/// Why a token was not accepted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuthError {
    /// No token was sent.
    Missing,
    /// The token is not one this service accepts. The reason is safe to show.
    Invalid(String),
    /// It was good, and has run out.
    Expired,
    /// The sign-in service could not be asked, so nobody can be told apart from anybody else right now. This is **not**
    /// a verdict on the token: it is answered 503 (try again), never 401 (sign in again), and never let through.
    Unavailable(String),
}

impl AuthError {
    /// The message the person sees.
    pub fn message(&self) -> String {
        match self {
            AuthError::Missing => {
                "Sign in first. Send the token from the sign-in service as 'Authorization: Bearer <token>'.".to_string()
            }
            AuthError::Invalid(why) => format!("The sign-in token was not accepted: {why}"),
            AuthError::Expired => "The sign-in token has expired. Sign in again.".to_string(),
            // The detail (an address, a timeout) is for the log, not for the person.
            AuthError::Unavailable(_) => {
                "Sign-in is not available right now. Nothing is wrong with your sign-in. Try again in a few seconds."
                    .to_string()
            }
        }
    }
}

/// Turns a token into the person it belongs to.
#[async_trait]
pub trait TokenVerifier: Send + Sync {
    async fn verify(&self, token: &str) -> Result<Principal, AuthError>;
}

/// The fake. The token `dev-alice` is the person `alice`. There is nothing to forge, which is the point: it lets the
/// whole platform be built and tested before the real IAM service exists. The server only allows it while it listens on
/// this machine alone.
pub struct DevVerifier;

#[async_trait]
impl TokenVerifier for DevVerifier {
    async fn verify(&self, token: &str) -> Result<Principal, AuthError> {
        let Some(name) = token.strip_prefix("dev-") else {
            return Err(AuthError::Invalid(
                "development tokens look like 'dev-alice' (letters, digits, dots, dashes and underscores).".into(),
            ));
        };
        let acceptable = !name.is_empty()
            && name.len() <= 64
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'));
        if !acceptable {
            return Err(AuthError::Invalid(
                "a development name is 1 to 64 letters, digits, dots, dashes or underscores."
                    .into(),
            ));
        }
        Ok(Principal {
            subject: name.to_string(),
            name: Some(name.to_string()),
        })
    }
}

/// The longest subject the database can keep (`VARCHAR(128)`). A real IAM id is a UUID, 36 characters.
const MAX_SUBJECT_BYTES: usize = 128;

/// The real verifier: the IAM service's access tokens (JWT, ES256), checked by [`iam_client`]. Local checks need no call to
/// the IAM service (it is only asked for its public keys now and then), so sign-in keeps working while it is down.
pub struct IamVerifier {
    client: IamClient,
}

impl IamVerifier {
    pub fn new(client: IamClient) -> IamVerifier {
        IamVerifier { client }
    }
}

#[async_trait]
impl TokenVerifier for IamVerifier {
    async fn verify(&self, token: &str) -> Result<Principal, AuthError> {
        match self.client.verify(token).await {
            Ok(verified) => {
                // The subject is stored as the owner of games. One too long for the column would fail later, in the
                // database, for a reason nobody could see here.
                if verified.subject.len() > MAX_SUBJECT_BYTES {
                    return Err(AuthError::Invalid(
                        "the token's subject is longer than this service can store.".into(),
                    ));
                }
                Ok(Principal {
                    subject: verified.subject,
                    name: verified.name,
                })
            }
            Err(VerifyError::Invalid(why)) => Err(AuthError::Invalid(why)),
            Err(VerifyError::Expired) => Err(AuthError::Expired),
            Err(VerifyError::Unavailable(why)) => {
                // Never the token, only why the IAM service could not be asked.
                tracing::warn!(
                    "The sign-in service could not be asked, so a request was answered 503: {why}"
                );
                Err(AuthError::Unavailable(why))
            }
        }
    }
}

/// Stands in until a real verifier is built, and refuses everyone. [`Auth::for_mode`] cannot build the IAM verifier (it
/// needs the settings and can fail), and a mode that asks for IAM must never end up open or on the fake.
struct NotConfigured;

#[async_trait]
impl TokenVerifier for NotConfigured {
    async fn verify(&self, _token: &str) -> Result<Principal, AuthError> {
        Err(AuthError::Unavailable(
            "CHESS_AUTH=iam was selected, but the verifier was not built (use Auth::iam).".into(),
        ))
    }
}

/// What the web board needs to sign people in with the IAM service (Authorization Code + PKCE). All of it is public: the
/// browser would be told the same by the IAM service's discovery document. Nothing secret is ever put here.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct IamBrowser {
    /// The IAM service's address (the `iss` of its tokens).
    #[schema(example = "https://login.example.com")]
    pub issuer: String,
    /// The browser client to sign in as.
    #[schema(example = "chess-web")]
    pub client_id: String,
    /// What to ask for.
    #[schema(example = "openid profile chess")]
    pub scope: String,
    /// Where to send the browser to sign in.
    pub authorize_url: String,
    /// Where the page trades the code (and later the refresh token) for tokens.
    pub token_url: String,
    /// Where the browser goes to sign out.
    pub logout_url: String,
    /// Where the page gives up a refresh token when signing out.
    pub revoke_url: String,
}

impl IamBrowser {
    fn new(issuer: &str, settings: &IamSettings) -> IamBrowser {
        IamBrowser {
            issuer: issuer.to_string(),
            client_id: settings.client_id.clone(),
            scope: settings.scope.clone(),
            authorize_url: format!("{issuer}/oauth2/authorize"),
            token_url: format!("{issuer}/oauth2/token"),
            logout_url: format!("{issuer}/connect/logout"),
            revoke_url: format!("{issuer}/oauth2/revoke"),
        }
    }
}

/// How this server checks people.
#[derive(Clone)]
pub struct Auth {
    pub mode: AuthMode,
    pub verifier: Arc<dyn TokenVerifier>,
    /// Where a person who is not signed in is sent. Shown by the web board.
    pub sign_in_url: Option<String>,
    /// How the web board signs in with the IAM service. Only with [`AuthMode::Iam`].
    pub iam: Option<IamBrowser>,
}

impl Auth {
    /// Nobody signs in.
    pub fn open() -> Auth {
        Auth {
            mode: AuthMode::Off,
            verifier: Arc::new(DevVerifier),
            sign_in_url: None,
            iam: None,
        }
    }

    /// Off, or the fake. For [`AuthMode::Iam`] this returns an `Auth` that refuses everybody (503): the real one needs
    /// the settings and can fail, so it is built with [`Auth::iam`], and this cannot accidentally leave the door open.
    pub fn for_mode(mode: AuthMode, sign_in_url: Option<String>) -> Auth {
        match mode {
            AuthMode::Off => Auth::open(),
            AuthMode::Dev => Auth {
                mode,
                verifier: Arc::new(DevVerifier),
                sign_in_url,
                iam: None,
            },
            AuthMode::Iam => Auth {
                mode,
                verifier: Arc::new(NotConfigured),
                sign_in_url,
                iam: None,
            },
        }
    }

    /// The real sign-in, from the `CHESS_IAM_*` settings. Fails with a message that names what is wrong.
    pub fn iam(settings: &IamSettings, sign_in_url: Option<String>) -> Result<Auth, String> {
        let client =
            IamClient::new(settings.client_config()?).map_err(|e| format!("CHESS_IAM_*: {e}"))?;
        Ok(Auth::with_iam_client(client, settings, sign_in_url))
    }

    /// The real sign-in around a client somebody else built (the tests make theirs against a fake IAM service). The
    /// browser's addresses come from the client's own (normalised) issuer.
    pub fn with_iam_client(
        client: IamClient,
        settings: &IamSettings,
        sign_in_url: Option<String>,
    ) -> Auth {
        let browser = IamBrowser::new(client.issuer(), settings);
        Auth {
            mode: AuthMode::Iam,
            verifier: Arc::new(IamVerifier::new(client)),
            sign_in_url,
            iam: Some(browser),
        }
    }

    /// Is a token needed to use the games?
    pub fn required(&self) -> bool {
        self.mode != AuthMode::Off
    }
}

/// The token in `Authorization: Bearer <token>`, if there is one.
pub fn bearer_token(headers: &HeaderMap) -> Option<&str> {
    let value = headers.get(AUTHORIZATION)?.to_str().ok()?.trim();
    let (scheme, token) = value.split_once(' ')?;
    (scheme.eq_ignore_ascii_case("bearer") && !token.trim().is_empty()).then(|| token.trim())
}

/// Guards the game routes. With sign-in switched on, a request without a good token is answered 401 before it reaches a
/// handler. A good one carries the person on to the handler (and back out, so the timing log can name them).
pub async fn require_auth(State(auth): State<Auth>, mut request: Request, next: Next) -> Response {
    if !logbook::branch!("auth.required", auth.required()) {
        return next.run(request).await;
    }
    let verdict = match bearer_token(request.headers()) {
        Some(token) => auth.verifier.verify(token).await,
        None => Err(AuthError::Missing),
    };
    match verdict {
        Ok(principal) => {
            request.extensions_mut().insert(principal.clone());
            let mut response = next.run(request).await;
            response.extensions_mut().insert(principal);
            response
        }
        Err(error) => ApiError::Unauthorized(error).into_response(),
    }
}

/// The person making the request, or nobody when sign-in is off. A handler that takes this never sees an unauthenticated
/// request while sign-in is on: [`require_auth`] has already turned it away.
#[derive(Debug, Clone, Default)]
pub struct Caller(pub Option<Principal>);

impl Caller {
    pub fn subject(&self) -> Option<&str> {
        self.0.as_ref().map(|p| p.subject.as_str())
    }
}

impl<S: Send + Sync> FromRequestParts<S> for Caller {
    type Rejection = Infallible;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Infallible> {
        Ok(Caller(parts.extensions.get::<Principal>().cloned()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn dev(token: &str) -> Result<Principal, AuthError> {
        DevVerifier.verify(token).await
    }

    #[tokio::test]
    async fn a_dev_token_names_the_person() {
        let alice = dev("dev-alice").await.unwrap();
        assert_eq!(alice.subject, "alice");
        assert_eq!(alice.name.as_deref(), Some("alice"));
        assert_eq!(dev("dev-a.b_c-9").await.unwrap().subject, "a.b_c-9");
    }

    #[tokio::test]
    async fn anything_else_is_refused() {
        for bad in [
            "alice",
            "dev-",
            "dev-has space",
            "dev-slash/",
            "Dev-alice",
            "",
            &format!("dev-{}", "x".repeat(65)),
        ] {
            assert!(
                matches!(dev(bad).await, Err(AuthError::Invalid(_))),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn the_bearer_token_is_read_from_the_header() {
        let with = |value: &str| {
            let mut headers = HeaderMap::new();
            headers.insert(AUTHORIZATION, value.parse().unwrap());
            headers
        };
        assert_eq!(bearer_token(&with("Bearer dev-alice")), Some("dev-alice"));
        assert_eq!(
            bearer_token(&with("bearer   dev-alice  ")),
            Some("dev-alice")
        );
        assert_eq!(bearer_token(&with("Basic dev-alice")), None);
        assert_eq!(bearer_token(&with("Bearer")), None);
        assert_eq!(bearer_token(&HeaderMap::new()), None);
    }

    #[test]
    fn messages_tell_the_person_what_to_do() {
        assert!(
            AuthError::Missing
                .message()
                .contains("Authorization: Bearer")
        );
        assert!(AuthError::Expired.message().contains("Sign in again"));
        // an outage is not the person's fault, and does not repeat the detail
        let outage = AuthError::Unavailable("connection refused by 10.0.0.5:9000".into()).message();
        assert!(
            outage.contains("Try again") && !outage.contains("10.0.0.5"),
            "{outage}"
        );
        assert!(!outage.contains("Sign in again"));
        assert!(
            AuthError::Invalid("because".into())
                .message()
                .ends_with("because")
        );
    }
}
