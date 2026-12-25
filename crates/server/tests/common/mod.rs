//! Shared tools for the API tests: a scripted stand-in for Stockfish, and an in-process HTTP client for the router.
#![allow(dead_code)]

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, Method, Request, StatusCode};
use chess_core::{Position, Score};
use chess_server::auth::Auth;
use chess_server::{AppState, Config, router};
use engine::{
    ChessEngine, EngineError, EngineLine, EngineStatus, Lane, SearchRequest, SearchResult,
};
use serde_json::{Value, json};
use tower::ServiceExt;

pub const START: &str = "rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1";

// ---------------------------------------------------------------------- the scripted engine

/// A deterministic stand-in for Stockfish: its "best move" is the first legal move (they are sorted) and its evaluation
/// is whatever the test scripted for a FEN (default 0, from White's point of view). It records every request it gets.
#[derive(Default)]
pub struct ScriptedEngine {
    requests: Mutex<Vec<SearchRequest>>,
    white_scores: Mutex<HashMap<String, Score>>,
    down: AtomicBool,
    busy: AtomicBool,
    review_delay_ms: AtomicU64,
}

impl ScriptedEngine {
    pub fn new() -> Arc<ScriptedEngine> {
        Arc::new(ScriptedEngine::default())
    }

    pub fn requests(&self) -> Vec<SearchRequest> {
        self.requests.lock().unwrap().clone()
    }

    pub fn clear_requests(&self) {
        self.requests.lock().unwrap().clear();
    }

    pub fn requests_on(&self, lane: Lane) -> Vec<SearchRequest> {
        self.requests()
            .into_iter()
            .filter(|r| r.lane == lane)
            .collect()
    }

    pub fn script(&self, fen: &str, score: Score) {
        self.white_scores
            .lock()
            .unwrap()
            .insert(fen.to_string(), score);
    }

    pub fn set_down(&self, down: bool) {
        self.down.store(down, Ordering::SeqCst);
    }

    /// Every search is refused as busy, the way a full queue would.
    pub fn set_busy(&self, busy: bool) {
        self.busy.store(busy, Ordering::SeqCst);
    }

    /// Makes every review search take this long, so a test can look at a review that is still running.
    pub fn set_review_delay(&self, millis: u64) {
        self.review_delay_ms.store(millis, Ordering::SeqCst);
    }
}

#[async_trait]
impl ChessEngine for ScriptedEngine {
    async fn search(&self, request: SearchRequest) -> Result<SearchResult, EngineError> {
        if self.down.load(Ordering::SeqCst) {
            return Err(EngineError::Unavailable("scripted engine is down".into()));
        }
        if self.busy.load(Ordering::SeqCst) {
            return Err(EngineError::Busy {
                message: "Stockfish is busy with other searches. Try again in a few seconds."
                    .into(),
                retry_after_secs: 5,
            });
        }
        let delay = self.review_delay_ms.load(Ordering::SeqCst);
        if request.lane == Lane::Review && delay > 0 {
            tokio::time::sleep(Duration::from_millis(delay)).await;
        }
        self.requests.lock().unwrap().push(request.clone());

        let position = request.position.resulting()?;
        let legal = position
            .legal_moves()
            .map_err(|e| EngineError::Invalid(e.to_string()))?
            .to_vec();
        if legal.is_empty() {
            return Ok(SearchResult {
                lines: vec![],
                best_move_uci: None,
            });
        }
        let scripted = self
            .white_scores
            .lock()
            .unwrap()
            .get(&position.fen())
            .copied();
        let lines = legal
            .iter()
            .take(request.multi_pv as usize)
            .enumerate()
            .map(|(i, uci)| EngineLine {
                multipv: i as u32 + 1,
                depth: 10,
                score: if i == 0 {
                    scripted.unwrap_or(Score::centipawns(0))
                } else {
                    Score::centipawns(-10 * i as i32)
                },
                uci: vec![uci.clone()],
                san: position.san_line(std::slice::from_ref(uci)),
            })
            .collect();
        Ok(SearchResult {
            lines,
            best_move_uci: Some(legal[0].clone()),
        })
    }

    async fn status(&self) -> EngineStatus {
        if self.down.load(Ordering::SeqCst) {
            EngineStatus::Down {
                message: "scripted engine is down".into(),
            }
        } else {
            EngineStatus::Up {
                name: "ScriptedFish".into(),
            }
        }
    }
}

// ---------------------------------------------------------------------- an in-process client

/// What came back from one request.
pub struct Reply {
    pub status: StatusCode,
    pub headers: HeaderMap,
    pub body: String,
    pub json: Value,
}

impl Reply {
    /// Asserts the status and returns the JSON body.
    #[track_caller]
    pub fn expect(self, status: u16) -> Value {
        assert_eq!(
            self.status.as_u16(),
            status,
            "unexpected status. Body: {}",
            self.body.chars().take(400).collect::<String>()
        );
        self.json
    }

    #[track_caller]
    pub fn header(&self, name: &str) -> String {
        self.headers
            .get(name)
            .unwrap_or_else(|| panic!("no {name} header. Headers: {:?}", self.headers))
            .to_str()
            .unwrap()
            .to_string()
    }
}

pub struct Api {
    app: Router,
}

impl Api {
    pub fn new(engine: Arc<dyn ChessEngine>, config: &Config) -> Api {
        Api {
            app: router(AppState::new(config, engine), config),
        }
    }

    /// The API with its own way of checking people, instead of the one the config asks for.
    pub fn with_auth(engine: Arc<dyn ChessEngine>, config: &Config, auth: Auth) -> Api {
        Api {
            app: router(AppState::with_auth(config, engine, auth), config),
        }
    }

    /// A client for a router somebody else built, so a test can also serve that same router over a real socket.
    pub fn from_router(app: Router) -> Api {
        Api { app }
    }

    /// One request with a bearer token.
    pub async fn send_as(
        &self,
        token: &str,
        method: Method,
        path: &str,
        body: Option<&str>,
    ) -> Reply {
        self.send_with(
            method,
            path,
            body,
            &[("authorization", &format!("Bearer {token}"))],
        )
        .await
    }

    pub async fn get_as(&self, token: &str, path: &str) -> Reply {
        self.send_as(token, Method::GET, path, None).await
    }

    pub async fn post_as(&self, token: &str, path: &str, body: &str) -> Reply {
        self.send_as(token, Method::POST, path, Some(body)).await
    }

    pub async fn send(&self, method: Method, path: &str, body: Option<&str>) -> Reply {
        self.send_with(method, path, body, &[]).await
    }

    pub async fn send_with(
        &self,
        method: Method,
        path: &str,
        body: Option<&str>,
        headers: &[(&str, &str)],
    ) -> Reply {
        let mut builder = Request::builder().method(method).uri(path);
        if body.is_some() {
            builder = builder.header("content-type", "application/json");
        }
        for (name, value) in headers {
            builder = builder.header(*name, *value);
        }
        let request = builder
            .body(Body::from(body.unwrap_or("").to_string()))
            .unwrap();
        let response = self
            .app
            .clone()
            .oneshot(request)
            .await
            .expect("the router never fails");
        let status = response.status();
        let headers = response.headers().clone();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let body = String::from_utf8_lossy(&bytes).into_owned();
        let json = serde_json::from_str(&body).unwrap_or(Value::Null);
        Reply {
            status,
            headers,
            body,
            json,
        }
    }

    pub async fn get(&self, path: &str) -> Reply {
        self.send(Method::GET, path, None).await
    }

    pub async fn post(&self, path: &str, body: &str) -> Reply {
        self.send(Method::POST, path, Some(body)).await
    }

    /// A POST with no body at all.
    pub async fn post_empty(&self, path: &str) -> Reply {
        self.send(Method::POST, path, None).await
    }

    /// Creates a game and returns its view.
    pub async fn create(&self, body: &str) -> Value {
        self.post("/api/v1/games", body).await.expect(201)
    }

    pub async fn create_play(&self, color: &str, skill: u8) -> Value {
        self.create(&format!(
            r#"{{"mode":"PLAY","humanColor":"{color}","skillLevel":{skill}}}"#
        ))
        .await
    }

    pub async fn create_sandbox(&self, fen: Option<&str>) -> Value {
        match fen {
            None => self.create(r#"{"mode":"SANDBOX"}"#).await,
            Some(fen) => {
                self.create(&json!({"mode": "SANDBOX", "fen": fen}).to_string())
                    .await
            }
        }
    }

    pub async fn get_game(&self, id: &str) -> Value {
        self.get(&format!("/api/v1/games/{id}")).await.expect(200)
    }

    /// A move that must be accepted. Returns the game.
    pub async fn play(&self, id: &str, uci: &str) -> Value {
        self.post(
            &format!("/api/v1/games/{id}/moves"),
            &json!({"uci": uci}).to_string(),
        )
        .await
        .expect(200)
    }
}

pub fn id_of(game: &Value) -> String {
    game["id"].as_str().expect("a game id").to_string()
}

/// The strings of a JSON array.
pub fn strings(value: &Value) -> Vec<String> {
    value
        .as_array()
        .expect("an array")
        .iter()
        .map(|v| v.as_str().expect("a string").to_string())
        .collect()
}

pub fn start_position() -> Position {
    Position::start()
}

/// A config for tests: review off unless a test turns it on, and no log files.
pub fn config() -> Config {
    let mut config = Config::default();
    config.review.enabled = false;
    config
}
