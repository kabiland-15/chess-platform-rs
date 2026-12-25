//! A client that hangs up takes its request with it. The Java version could not do this: a closed browser tab left its
//! search running. This test uses a real TCP connection, because the router alone has no connection to lose.

mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use chess_server::{AppState, router};
use common::{START, config};
use engine::{ChessEngine, EngineError, EngineStatus, SearchRequest, SearchResult};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

/// What the engine saw: when a search started and when its caller dropped it.
#[derive(Default)]
struct Flags {
    entered: AtomicBool,
    dropped: AtomicBool,
}

struct NoteDrop(Arc<Flags>);

impl Drop for NoteDrop {
    fn drop(&mut self) {
        self.0.dropped.store(true, Ordering::SeqCst);
    }
}

/// An engine whose search never ends.
struct HangingEngine(Arc<Flags>);

#[async_trait]
impl ChessEngine for HangingEngine {
    async fn search(&self, _request: SearchRequest) -> Result<SearchResult, EngineError> {
        let _note = NoteDrop(self.0.clone());
        self.0.entered.store(true, Ordering::SeqCst);
        std::future::pending::<()>().await;
        unreachable!("the search never ends")
    }

    async fn status(&self) -> EngineStatus {
        EngineStatus::Up {
            name: "HangingFish".into(),
        }
    }
}

/// One request over a fresh connection. Reads the whole answer.
async fn http(address: &str, method: &str, path: &str, body: &str) -> (u16, String) {
    let mut stream = TcpStream::connect(address).await.unwrap();
    let request = format!(
        "{method} {path} HTTP/1.1\r\nHost: {address}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut answer = String::new();
    stream.read_to_string(&mut answer).await.unwrap();
    let status = answer.split_whitespace().nth(1).unwrap().parse().unwrap();
    (
        status,
        answer.split("\r\n\r\n").nth(1).unwrap_or("").to_string(),
    )
}

async fn wait_for(flag: &AtomicBool, what: &str) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !flag.load(Ordering::SeqCst) {
        assert!(Instant::now() < deadline, "timed out waiting for: {what}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[tokio::test]
async fn hanging_up_drops_the_engine_search() {
    let flags = Arc::new(Flags::default());
    let config = config();
    let app = router(
        AppState::new(&config, Arc::new(HangingEngine(flags.clone()))),
        &config,
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap().to_string();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let (status, body) = http(
        &address,
        "POST",
        "/api/v1/games",
        &format!(r#"{{"mode":"SANDBOX","fen":"{START}"}}"#),
    )
    .await;
    assert_eq!(status, 201);
    let id = serde_json::from_str::<serde_json::Value>(&body).unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();

    // Ask for an analysis, which hangs, and wait until the engine is really working on it.
    let mut client = TcpStream::connect(&address).await.unwrap();
    let request = format!(
        "POST /api/v1/games/{id}/analysis HTTP/1.1\r\nHost: {address}\r\nContent-Type: application/json\r\nContent-Length: 2\r\n\r\n{{}}"
    );
    client.write_all(request.as_bytes()).await.unwrap();
    wait_for(&flags.entered, "the search to start").await;
    assert!(
        !flags.dropped.load(Ordering::SeqCst),
        "the client is still connected"
    );

    // The client goes away.
    drop(client);
    wait_for(
        &flags.dropped,
        "the search to be dropped after the client hung up",
    )
    .await;
}
