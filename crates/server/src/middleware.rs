//! CORS for `/api`, and the access log of the API.

use std::sync::Arc;
use std::time::Duration;

use axum::extract::{Request, State};
use axum::http::header::{
    ACCESS_CONTROL_ALLOW_HEADERS, ACCESS_CONTROL_ALLOW_METHODS, ACCESS_CONTROL_ALLOW_ORIGIN,
    ACCESS_CONTROL_MAX_AGE, ACCESS_CONTROL_REQUEST_HEADERS, ACCESS_CONTROL_REQUEST_METHOD, HOST,
    ORIGIN, VARY,
};
use axum::http::{HeaderValue, Method, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};

use crate::auth::Principal;

// ---------------------------------------------------------------------- CORS

/// Lets browsers on the configured origins call `/api`. The list lives in the configuration, not in handlers.
///
/// * An origin that matches a pattern gets the CORS headers, and a preflight is answered at once.
/// * A request from the same origin as the server (the bundled web board) needs no CORS and passes.
/// * Any other origin is refused with 403, as the Java version did.
pub async fn cors(
    State(patterns): State<Arc<Vec<String>>>,
    request: Request,
    next: Next,
) -> Response {
    if !request.uri().path().starts_with("/api/") {
        return next.run(request).await;
    }
    let Some(origin) = request
        .headers()
        .get(ORIGIN)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string)
    else {
        return next.run(request).await;
    };
    let allowed = logbook::branch!(
        "cors.origin_listed",
        patterns
            .iter()
            .any(|pattern| origin_matches(pattern, &origin)),
        origin = origin.as_str()
    );
    let same_origin = logbook::branch!(
        "cors.origin_is_this_server",
        request
            .headers()
            .get(HOST)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|host| {
                origin
                    .strip_prefix("http://")
                    .or(origin.strip_prefix("https://"))
                    == Some(host)
            }),
        origin = origin.as_str()
    );
    if !allowed && !same_origin {
        tracing::warn!("CORS: refused a request from the origin {origin}");
        return (StatusCode::FORBIDDEN, "Invalid CORS request").into_response();
    }

    let preflight = request.method() == Method::OPTIONS
        && request
            .headers()
            .contains_key(ACCESS_CONTROL_REQUEST_METHOD);
    let asked_headers = request
        .headers()
        .get(ACCESS_CONTROL_REQUEST_HEADERS)
        .cloned();

    let mut response = if preflight {
        StatusCode::OK.into_response()
    } else {
        next.run(request).await
    };
    if allowed {
        let headers = response.headers_mut();
        if let Ok(value) = HeaderValue::from_str(&origin) {
            headers.insert(ACCESS_CONTROL_ALLOW_ORIGIN, value);
        }
        headers.append(VARY, HeaderValue::from_static("Origin"));
        if preflight {
            headers.insert(
                ACCESS_CONTROL_ALLOW_METHODS,
                HeaderValue::from_static("GET,POST,PUT,PATCH,DELETE,OPTIONS"),
            );
            if let Some(asked) = asked_headers {
                headers.insert(ACCESS_CONTROL_ALLOW_HEADERS, asked);
            }
            headers.insert(ACCESS_CONTROL_MAX_AGE, HeaderValue::from_static("3600"));
        }
    }
    response
}

/// Does `origin` match `pattern`? `*` stands for anything. At the end of a pattern after a colon (`http://localhost:*`)
/// it stands for a port, so only digits match there.
pub fn origin_matches(pattern: &str, origin: &str) -> bool {
    if pattern == "*" {
        return true;
    }
    if let Some(prefix) = pattern.strip_suffix(":*") {
        return origin
            .strip_prefix(prefix)
            .and_then(|rest| rest.strip_prefix(':'))
            .is_some_and(|port| !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()));
    }
    if !pattern.contains('*') {
        return pattern == origin;
    }
    // A general `*`: split on it and require the pieces in order, anchored at both ends.
    let pieces: Vec<&str> = pattern.split('*').collect();
    let (first, last) = (pieces[0], pieces[pieces.len() - 1]);
    if !origin.starts_with(first)
        || !origin.ends_with(last)
        || origin.len() < first.len() + last.len()
    {
        return false;
    }
    let mut rest = &origin[first.len()..origin.len() - last.len()];
    for piece in &pieces[1..pieces.len() - 1] {
        match rest.find(piece) {
            Some(at) => rest = &rest[at + piece.len()..],
            None => return false,
        }
    }
    true
}

// ---------------------------------------------------------------------- the access log

/// The access log of the API: one line per `/api` call with its time, to the access log file (not the console). The
/// framework does the work; this says which calls to leave out, when to call one slow, and how to name the person.
///
/// A health check that succeeds quickly is left out, because the web board asks every few seconds and would drown the file.
pub fn access_log(slow_ms: u64) -> logbook::http::AccessLog {
    logbook::http::AccessLog::new()
        .only_under("/api/")
        .slow(Duration::from_millis(slow_ms))
        .quiet_path("/api/v1/health")
        .who(|response| {
            response
                .extensions()
                .get::<Principal>()
                .map(|p| logbook::http::User {
                    id: p.subject.clone(),
                    name: p.name.clone(),
                })
        })
}

#[cfg(test)]
mod tests {
    use super::origin_matches;

    #[test]
    fn a_port_wildcard_matches_only_digits() {
        assert!(origin_matches(
            "http://localhost:*",
            "http://localhost:5173"
        ));
        assert!(origin_matches("http://[::1]:*", "http://[::1]:8080"));
        assert!(!origin_matches("http://localhost:*", "http://localhost"));
        assert!(!origin_matches(
            "http://localhost:*",
            "http://localhost:80.evil.example"
        ));
        assert!(!origin_matches(
            "http://localhost:*",
            "http://localhostx:80"
        ));
        assert!(!origin_matches("http://localhost:*", "http://evil.example"));
    }

    #[test]
    fn exact_and_general_wildcard_patterns() {
        assert!(origin_matches(
            "https://chess.example",
            "https://chess.example"
        ));
        assert!(!origin_matches(
            "https://chess.example",
            "https://chess.example.evil"
        ));
        assert!(origin_matches(
            "https://*.example.com",
            "https://play.example.com"
        ));
        assert!(!origin_matches(
            "https://*.example.com",
            "https://example.org"
        ));
        assert!(origin_matches("*", "https://anything"));
    }
}
