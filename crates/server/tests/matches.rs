//! Two-player matches, end to end: the real server on a real socket, two WebSocket clients, and REST for the rest.

mod common;

use std::time::Duration;

use axum::http::StatusCode;
use chess_server::config::AuthMode;
use chess_server::{AppState, Config, router};
use common::{Api, ScriptedEngine, config};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::{self, Message};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};

type Ws = WebSocketStream<MaybeTlsStream<TcpStream>>;

const ALICE: &str = "dev-alice";
const BOB: &str = "dev-bob";
const CAROL: &str = "dev-carol";

struct Table {
    api: Api,
    addr: String,
}

impl Table {
    async fn start() -> Table {
        Table::start_with(|_| {}).await
    }

    async fn start_with(tweak: impl FnOnce(&mut Config)) -> Table {
        let mut config = config();
        config.auth = Some(AuthMode::Dev);
        tweak(&mut config);
        Table::serve(config).await
    }

    async fn serve(config: Config) -> Table {
        let state = AppState::new(&config, ScriptedEngine::new());
        let api = Api::from_router(router(state.clone(), &config));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let app = router(state, &config);
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        Table { api, addr }
    }

    /// Makes a match as `token` and returns its id.
    async fn create(&self, token: &str, body: Value) -> String {
        let made = self
            .api
            .post_as(token, "/api/v1/matches", &body.to_string())
            .await
            .expect(201);
        made["id"].as_str().unwrap().to_string()
    }

    async fn join(&self, token: &str, id: &str) -> Value {
        self.api
            .post_as(token, &format!("/api/v1/matches/{id}/join"), "")
            .await
            .expect(200)
    }

    async fn ticket(&self, token: &str, id: &str) -> String {
        let t = self
            .api
            .post_as(token, &format!("/api/v1/matches/{id}/ticket"), "")
            .await
            .expect(200);
        t["ticket"].as_str().unwrap().to_string()
    }

    fn url(&self, id: &str, ticket: &str) -> String {
        format!(
            "ws://{}/api/v1/matches/{id}/live?ticket={ticket}",
            self.addr
        )
    }

    /// Opens a WebSocket the way a browser would: with a fresh ticket.
    async fn open(&self, token: &str, id: &str) -> Ws {
        let ticket = self.ticket(token, id).await;
        let (ws, _) = connect_async(self.url(id, &ticket))
            .await
            .expect("the WebSocket opens");
        ws
    }

    /// A signed-in pair with a running match, both connected. Returns (id, alice's socket, bob's socket).
    async fn pair(&self, body: Value) -> (String, Ws, Ws) {
        let id = self.create(ALICE, body).await;
        self.join(BOB, &id).await;
        let mut alice = self.open(ALICE, &id).await;
        let mut bob = self.open(BOB, &id).await;
        state_where(&mut alice, |s| s["opponentConnected"] == true).await;
        state_where(&mut bob, |s| s["opponentConnected"] == true).await;
        (id, alice, bob)
    }
}

/// The next message of any kind.
async fn next(ws: &mut Ws) -> Value {
    loop {
        let message = tokio::time::timeout(Duration::from_secs(5), ws.next())
            .await
            .expect("a message arrived in time")
            .expect("the socket is open")
            .expect("no protocol error");
        if let Message::Text(text) = message {
            return serde_json::from_str(text.as_str()).unwrap();
        }
    }
}

/// The next error message, skipping the state messages that may be queued before it.
async fn next_error(ws: &mut Ws) -> Value {
    for _ in 0..50 {
        let message = next(ws).await;
        if message["type"] == "error" {
            return message;
        }
    }
    panic!("no error arrived");
}

/// Reads until a state message that satisfies the test, and returns that match.
async fn state_where(ws: &mut Ws, accept: impl Fn(&Value) -> bool) -> Value {
    let mut last = Value::Null;
    for _ in 0..50 {
        let message = tokio::time::timeout(Duration::from_secs(5), next(ws)).await;
        let Ok(message) = message else { break };
        if message["type"] == "state" {
            if accept(&message["match"]) {
                return message["match"].clone();
            }
            last = message["match"].clone();
        }
    }
    panic!("no state like that arrived. The last one was: {last}");
}

async fn say(ws: &mut Ws, message: Value) {
    ws.send(Message::text(message.to_string())).await.unwrap();
}

async fn mv(ws: &mut Ws, uci: &str, ply: usize) {
    say(ws, json!({"type": "move", "uci": uci, "ply": ply})).await;
}

fn plies(s: &Value) -> usize {
    s["history"].as_array().unwrap().len()
}

// ---------------------------------------------------------------------- a whole match

#[tokio::test]
async fn two_friends_play_a_match_to_checkmate_and_then_analyse_it() {
    let table = Table::start().await;

    // Alice makes a match, as White. It waits for a second player.
    let made = table
        .api
        .post_as(
            ALICE,
            "/api/v1/matches",
            r#"{"timeControl":{"initialSeconds":300,"incrementSeconds":2},"color":"WHITE"}"#,
        )
        .await;
    assert!(made.header("location").starts_with("/api/v1/matches/"));
    let made = made.expect(201);
    let id = made["id"].as_str().unwrap().to_string();
    assert_eq!(made["status"], "WAITING");
    assert_eq!(made["mode"], "MATCH");
    assert_eq!(made["white"]["subject"], "alice");
    assert_eq!(made["black"], Value::Null);
    assert_eq!(made["humanColor"], "WHITE");
    assert_eq!(
        made["timeControl"],
        json!({"initialSeconds": 300, "incrementSeconds": 2})
    );
    assert_eq!(made["clocks"]["whiteMillis"], 300_000);
    assert_eq!(made["clocks"]["running"], Value::Null);
    assert_eq!(made["legalMoves"], json!([]), "nothing to play yet");

    // Bob follows the link.
    let joined = table.join(BOB, &id).await;
    assert_eq!(joined["status"], "IN_PROGRESS");
    assert_eq!(joined["black"]["name"], "bob");
    assert_eq!(joined["humanColor"], "BLACK");
    assert_eq!(joined["legalMoves"].as_array().unwrap().len(), 20);
    // Joining again, or the creator doing it, changes nothing.
    assert_eq!(table.join(BOB, &id).await["status"], "IN_PROGRESS");
    assert_eq!(table.join(ALICE, &id).await["humanColor"], "WHITE");

    let mut alice = table.open(ALICE, &id).await;
    let mut bob = table.open(BOB, &id).await;
    let s = state_where(&mut alice, |s| s["opponentConnected"] == true).await;
    assert_eq!(s["humanColor"], "WHITE");
    let s = state_where(&mut bob, |s| s["opponentConnected"] == true).await;
    assert_eq!(s["humanColor"], "BLACK", "each player sees their own side");

    // Scholar's mate.
    mv(&mut alice, "e2e4", 0).await;
    let s = state_where(&mut bob, |s| plies(s) == 1).await;
    assert_eq!(s["turn"], "BLACK");
    assert_eq!(s["history"][0]["san"], "e4");
    assert_eq!(s["history"][0]["color"], "WHITE");
    assert_eq!(s["history"][0]["moveNumber"], 1);
    assert_eq!(
        s["clocks"]["running"],
        Value::Null,
        "the first move is free"
    );

    mv(&mut bob, "e7e5", 1).await;
    let s = state_where(&mut alice, |s| plies(s) == 2).await;
    assert_eq!(
        s["clocks"]["running"], "WHITE",
        "the clocks start after both have moved"
    );
    assert_eq!(s["clocks"]["whiteMillis"], 300_000);

    let mut over = Value::Null;
    for (i, (who, uci)) in [
        ("a", "d1h5"),
        ("b", "b8c6"),
        ("a", "f1c4"),
        ("b", "g8f6"),
        ("a", "h5f7"),
    ]
    .into_iter()
    .enumerate()
    {
        let ply = i + 2;
        if who == "a" {
            mv(&mut alice, uci, ply).await;
        } else {
            mv(&mut bob, uci, ply).await;
        }
        state_where(&mut alice, |s| plies(s) == ply + 1).await;
        over = state_where(&mut bob, |s| plies(s) == ply + 1).await;
    }

    // The last move ended the match, and the same message says so.
    assert_eq!(over["status"], "FINISHED");
    assert_eq!(over["result"]["outcome"], "WHITE_WIN");
    assert_eq!(over["result"]["reason"], "CHECKMATE");
    assert_eq!(over["result"]["score"], "1-0");
    assert_eq!(over["legalMoves"], json!([]));
    assert_eq!(over["clocks"]["running"], Value::Null);
    assert_eq!(over["history"][6]["san"], "Qxf7#");

    // The result is there for either player to fetch later, and a stranger cannot read it.
    let fetched = table
        .api
        .get_as(BOB, &format!("/api/v1/matches/{id}"))
        .await
        .expect(200);
    assert_eq!(fetched["result"]["reason"], "CHECKMATE");
    assert_eq!(fetched["humanColor"], "BLACK");
    table
        .api
        .get_as(CAROL, &format!("/api/v1/matches/{id}"))
        .await
        .expect(404);

    // Now each can look it over with the engine, on a board of their own.
    let board = table
        .api
        .post_as(ALICE, &format!("/api/v1/matches/{id}/review"), "")
        .await;
    let location = board.header("location");
    let board = board.expect(201);
    assert_eq!(board["mode"], "SANDBOX");
    assert_eq!(board["history"].as_array().unwrap().len(), 7);
    assert_eq!(board["result"]["reason"], "CHECKMATE");
    assert_eq!(board["humanColor"], "WHITE");
    assert_eq!(
        location,
        format!("/api/v1/games/{}", board["id"].as_str().unwrap())
    );
    // The board is Alice's. Bob cannot see it, but can make his own.
    table.api.get_as(BOB, &location).await.expect(404);
    let bobs = table
        .api
        .post_as(BOB, &format!("/api/v1/matches/{id}/review"), "")
        .await
        .expect(201);
    assert_eq!(bobs["humanColor"], "BLACK");
    assert_ne!(bobs["id"], board["id"]);
}

#[tokio::test]
async fn a_match_cannot_be_analysed_while_it_is_being_played() {
    let table = Table::start().await;
    let id = table.create(ALICE, json!({})).await;
    table.join(BOB, &id).await;
    let refused = table
        .api
        .post_as(ALICE, &format!("/api/v1/matches/{id}/review"), "")
        .await
        .expect(409);
    assert!(
        refused["message"]
            .as_str()
            .unwrap()
            .contains("not finished")
    );
}

// ---------------------------------------------------------------------- what players may and may not do

#[tokio::test]
async fn a_bad_move_is_answered_with_an_error_and_the_match_goes_on() {
    let table = Table::start().await;
    let (_, mut alice, mut bob) = table.pair(json!({"color": "WHITE"})).await;

    // Not Bob's turn.
    mv(&mut bob, "e7e5", 0).await;
    let e = next_error(&mut bob).await;
    assert_eq!(e["type"], "error");
    assert_eq!(e["code"], "NOT_YOUR_TURN");

    // An illegal move comes back with the legal ones.
    mv(&mut alice, "e2e5", 0).await;
    let e = next_error(&mut alice).await;
    assert_eq!(e["code"], "ILLEGAL_MOVE");
    assert_eq!(e["legalMoves"].as_array().unwrap().len(), 20);

    // A move aimed at a position that is not there.
    mv(&mut alice, "e2e4", 5).await;
    let e = next_error(&mut alice).await;
    assert_eq!(e["code"], "STALE");
    assert!(e["message"].as_str().unwrap().contains("0 half moves"));

    // Nonsense.
    alice.send(Message::text("not json")).await.unwrap();
    assert_eq!(next_error(&mut alice).await["code"], "BAD_MESSAGE");
    say(&mut alice, json!({"type": "teleport"})).await;
    assert_eq!(next_error(&mut alice).await["code"], "BAD_MESSAGE");
    alice.send(Message::binary(vec![1, 2, 3])).await.unwrap();
    assert_eq!(next_error(&mut alice).await["code"], "BAD_MESSAGE");

    // Nothing changed, and a good move still works on the same connection.
    mv(&mut alice, "e2e4", 0).await;
    state_where(&mut bob, |s| plies(s) == 1).await;
}

#[tokio::test]
async fn the_players_can_draw_by_agreement_or_one_can_resign() {
    let table = Table::start().await;
    let (_, mut alice, mut bob) = table.pair(json!({"color": "WHITE"})).await;

    say(&mut alice, json!({"type": "offerDraw"})).await;
    assert_eq!(next_error(&mut alice).await["code"], "TOO_EARLY");

    mv(&mut alice, "e2e4", 0).await;
    mv(&mut bob, "e7e5", 1).await;
    state_where(&mut alice, |s| plies(s) == 2).await;

    say(&mut alice, json!({"type": "offerDraw"})).await;
    let s = state_where(&mut bob, |s| s["drawOffer"] == "WHITE").await;
    assert_eq!(s["status"], "IN_PROGRESS");
    say(&mut bob, json!({"type": "declineDraw"})).await;
    state_where(&mut alice, |s| {
        s["drawOffer"] == Value::Null && plies(s) == 2
    })
    .await;

    say(&mut bob, json!({"type": "offerDraw"})).await;
    state_where(&mut alice, |s| s["drawOffer"] == "BLACK").await;
    say(&mut alice, json!({"type": "acceptDraw"})).await;
    let s = state_where(&mut bob, |s| s["status"] == "FINISHED").await;
    assert_eq!(s["result"]["outcome"], "DRAW");
    assert_eq!(s["result"]["reason"], "AGREEMENT");

    // After the end, nothing more can be done.
    mv(&mut alice, "g1f3", 2).await;
    assert_eq!(next_error(&mut alice).await["code"], "MATCH_OVER");
}

#[tokio::test]
async fn resigning_and_aborting() {
    let table = Table::start().await;

    let (_, mut alice, mut bob) = table.pair(json!({"color": "WHITE"})).await;
    mv(&mut alice, "e2e4", 0).await;
    state_where(&mut bob, |s| plies(s) == 1).await;
    say(&mut bob, json!({"type": "abort"})).await;
    let s = state_where(&mut alice, |s| s["status"] == "ABORTED").await;
    assert_eq!(s["result"], Value::Null);

    let (_, mut alice, mut bob) = table.pair(json!({"color": "BLACK"})).await;
    // Alice is Black, so Bob is White and moves first.
    mv(&mut bob, "d2d4", 0).await;
    mv(&mut alice, "d7d5", 1).await;
    state_where(&mut bob, |s| plies(s) == 2).await;
    say(&mut bob, json!({"type": "abort"})).await;
    assert_eq!(next_error(&mut bob).await["code"], "CANNOT_ABORT");
    say(&mut alice, json!({"type": "resign"})).await;
    let s = state_where(&mut bob, |s| s["status"] == "FINISHED").await;
    assert_eq!(s["result"]["outcome"], "WHITE_WIN");
    assert_eq!(s["result"]["reason"], "RESIGNATION");
}

// ---------------------------------------------------------------------- the clock

#[tokio::test]
async fn a_clock_that_runs_out_ends_the_match_without_anyone_doing_anything() {
    let table = Table::start_with(|c| c.matches.min_initial_seconds = 1).await;
    let (id, mut alice, mut bob) = table
        .pair(json!({"color": "WHITE", "timeControl": {"initialSeconds": 1}}))
        .await;
    mv(&mut alice, "e2e4", 0).await;
    mv(&mut bob, "e7e5", 1).await;
    state_where(&mut alice, |s| plies(s) == 2).await;

    // White's clock runs, and White does not move.
    let started = std::time::Instant::now();
    let over = state_where(&mut bob, |s| s["status"] == "FINISHED").await;
    assert!(
        started.elapsed() >= Duration::from_millis(700),
        "it did not end early"
    );
    assert_eq!(over["result"]["outcome"], "BLACK_WIN");
    assert_eq!(over["result"]["reason"], "TIMEOUT");
    assert_eq!(over["clocks"]["whiteMillis"], 0);
    // A move sent after the flag fell is refused.
    mv(&mut alice, "g1f3", 2).await;
    assert_eq!(next_error(&mut alice).await["code"], "MATCH_OVER");
    table
        .api
        .get_as(ALICE, &format!("/api/v1/matches/{id}"))
        .await
        .expect(200);
}

#[tokio::test]
async fn the_clocks_of_an_untimed_match_do_not_exist() {
    let table = Table::start().await;
    let id = table.create(ALICE, json!({"timeControl": null})).await;
    let m = table.join(BOB, &id).await;
    assert_eq!(m["timeControl"], Value::Null);
    assert_eq!(m["clocks"], Value::Null);
}

#[tokio::test]
async fn time_controls_outside_the_limits_are_refused() {
    let table = Table::start().await;
    let create = |body: &'static str| table.api.post_as(ALICE, "/api/v1/matches", body);

    let r = create(r#"{"timeControl":{"initialSeconds":5}}"#)
        .await
        .expect(400);
    assert_eq!(
        r["reasons"],
        json!(["timeControl.initialSeconds: must be between 15 and 10800"])
    );
    let r = create(r#"{"timeControl":{"initialSeconds":300,"incrementSeconds":999}}"#)
        .await
        .expect(400);
    assert_eq!(
        r["reasons"],
        json!(["timeControl.incrementSeconds: must be between 0 and 180"])
    );
    let r = create(r#"{"timeControl":{"initialSeconds":1,"incrementSeconds":-1}}"#)
        .await
        .expect(400);
    assert_eq!(
        r["reasons"].as_array().unwrap().len(),
        2,
        "both problems are reported"
    );
    let r = create(r#"{"timeControl":{}}"#).await.expect(400);
    assert_eq!(
        r["reasons"],
        json!(["timeControl.initialSeconds: must not be null"])
    );
    create(r#"{"color":"PURPLE"}"#).await.expect(400);
    create(r#"{"colour":"WHITE"}"#).await.expect(400);
    create("").await.expect(400);
    // The edges are fine.
    create(r#"{"timeControl":{"initialSeconds":15,"incrementSeconds":0}}"#)
        .await
        .expect(201);
    create(r#"{"timeControl":{"initialSeconds":10800,"incrementSeconds":180}}"#)
        .await
        .expect(201);
}

// ---------------------------------------------------------------------- leaving and coming back

#[tokio::test]
async fn a_player_can_close_the_tab_and_come_back() {
    let table = Table::start().await;
    let (id, mut alice, mut bob) = table.pair(json!({"color": "WHITE"})).await;
    mv(&mut alice, "e2e4", 0).await;
    state_where(&mut bob, |s| plies(s) == 1).await;

    bob.close(None).await.unwrap();
    drop(bob);
    let s = state_where(&mut alice, |s| s["opponentConnected"] == false).await;
    assert_eq!(s["canClaimAbandon"], false, "not yet");

    // Alice moves while Bob is away. Bob comes back and finds everything as it is.
    // (A reply of his is due, so Alice cannot move twice: this only checks the match survives.)
    let mut bob = table.open(BOB, &id).await;
    let s = state_where(&mut bob, |s| s["opponentConnected"] == true).await;
    assert_eq!(plies(&s), 1);
    assert_eq!(s["history"][0]["uci"], "e2e4");
    assert_eq!(s["humanColor"], "BLACK");
    state_where(&mut alice, |s| s["opponentConnected"] == true).await;
    mv(&mut bob, "e7e5", 1).await;
    state_where(&mut alice, |s| plies(s) == 2).await;
}

#[tokio::test]
async fn a_second_tab_keeps_a_player_present() {
    let table = Table::start().await;
    let (id, mut alice, bob) = table.pair(json!({})).await;
    let second = table.open(BOB, &id).await;
    drop(bob);
    // One tab is still open: Bob is still there.
    tokio::time::sleep(Duration::from_millis(300)).await;
    let s = table
        .api
        .get_as(ALICE, &format!("/api/v1/matches/{id}"))
        .await
        .expect(200);
    assert_eq!(s["opponentConnected"], true);
    drop(second);
    state_where(&mut alice, |s| s["opponentConnected"] == false).await;
}

#[tokio::test]
async fn a_player_who_stays_away_can_be_beaten_by_claiming_the_win() {
    let table = Table::start_with(|c| c.matches.abandon_grace_seconds = 1).await;
    let (_, mut alice, mut bob) = table.pair(json!({"color": "WHITE"})).await;
    mv(&mut alice, "e2e4", 0).await;
    mv(&mut bob, "e7e5", 1).await;
    state_where(&mut alice, |s| plies(s) == 2).await;

    say(&mut alice, json!({"type": "claimAbandon"})).await;
    assert_eq!(next_error(&mut alice).await["code"], "CANNOT_CLAIM");

    drop(bob);
    state_where(&mut alice, |s| s["opponentConnected"] == false).await;
    let s = state_where(&mut alice, |s| s["canClaimAbandon"] == true).await;
    assert_eq!(s["abandonGraceSeconds"], 1);
    say(&mut alice, json!({"type": "claimAbandon"})).await;
    let s = state_where(&mut alice, |s| s["status"] == "FINISHED").await;
    assert_eq!(s["result"]["outcome"], "WHITE_WIN");
    assert_eq!(s["result"]["reason"], "ABANDONMENT");
}

#[tokio::test]
async fn a_connection_that_goes_silent_is_closed_and_counts_as_gone() {
    let table = Table::start_with(|c| c.matches.heartbeat_seconds = 1).await;
    let (_, mut alice, bob) = table.pair(json!({})).await;
    // Bob's client stops reading, so it never answers the server's pings. Alice's keeps being read, and so keeps
    // answering.
    let _silent = bob;
    let started = std::time::Instant::now();
    state_where(&mut alice, |s| s["opponentConnected"] == false).await;
    let waited = started.elapsed();
    assert!(
        waited >= Duration::from_secs(2) && waited < Duration::from_secs(6),
        "about three heartbeats, took {waited:?}"
    );
}

// ---------------------------------------------------------------------- tickets and who may connect

#[tokio::test]
async fn a_ticket_opens_one_connection_only() {
    let table = Table::start().await;
    let id = table.create(ALICE, json!({})).await;
    let ticket = table.ticket(ALICE, &id).await;
    let (_first, _) = connect_async(table.url(&id, &ticket))
        .await
        .expect("the first use works");
    let second = connect_async(table.url(&id, &ticket)).await.unwrap_err();
    assert_http_status(second, 401);
}

#[tokio::test]
async fn a_ticket_is_for_one_match_and_one_person() {
    let table = Table::start().await;
    let one = table.create(ALICE, json!({})).await;
    let two = table.create(ALICE, json!({})).await;
    let ticket = table.ticket(ALICE, &one).await;
    assert_http_status(
        connect_async(table.url(&two, &ticket)).await.unwrap_err(),
        401,
    );
    // And it was used up by the attempt.
    assert_http_status(
        connect_async(table.url(&one, &ticket)).await.unwrap_err(),
        401,
    );
    assert_http_status(
        connect_async(table.url(&one, "made-up")).await.unwrap_err(),
        401,
    );
    // Without a ticket or a token there is nobody to let in.
    let bare = format!("ws://{}/api/v1/matches/{one}/live", table.addr);
    assert_http_status(connect_async(bare).await.unwrap_err(), 401);
}

#[tokio::test]
async fn a_ticket_runs_out() {
    let table = Table::start_with(|c| c.matches.ticket_seconds = 1).await;
    let id = table.create(ALICE, json!({})).await;
    let ticket = table.ticket(ALICE, &id).await;
    tokio::time::sleep(Duration::from_millis(1200)).await;
    assert_http_status(
        connect_async(table.url(&id, &ticket)).await.unwrap_err(),
        401,
    );
}

#[tokio::test]
async fn a_client_that_can_send_headers_may_use_its_token_instead_of_a_ticket() {
    let table = Table::start().await;
    let id = table.create(ALICE, json!({})).await;
    let mut request = format!("ws://{}/api/v1/matches/{id}/live", table.addr)
        .into_client_request()
        .unwrap();
    request
        .headers_mut()
        .insert("authorization", format!("Bearer {ALICE}").parse().unwrap());
    let (mut ws, _) = connect_async(request).await.expect("a token is enough");
    let s = state_where(&mut ws, |_| true).await;
    assert_eq!(s["id"], id.as_str());

    let mut bad = format!("ws://{}/api/v1/matches/{id}/live", table.addr)
        .into_client_request()
        .unwrap();
    bad.headers_mut()
        .insert("authorization", "Bearer nonsense".parse().unwrap());
    assert_http_status(connect_async(bad).await.unwrap_err(), 401);
}

#[tokio::test]
async fn only_the_players_can_see_or_enter_a_match() {
    let table = Table::start().await;
    let id = table.create(ALICE, json!({})).await;
    table.join(BOB, &id).await;
    let path = format!("/api/v1/matches/{id}");

    for (who, expected) in [(CAROL, 404u16)] {
        table.api.get_as(who, &path).await.expect(expected);
        table
            .api
            .post_as(who, &format!("{path}/ticket"), "")
            .await
            .expect(expected);
        table
            .api
            .post_as(who, &format!("{path}/review"), "")
            .await
            .expect(expected);
    }
    // Carol cannot take a third seat.
    table
        .api
        .post_as(CAROL, &format!("{path}/join"), "")
        .await
        .expect(409);
    // And a ticket Carol got for some other match of hers does not work here.
    let hers = table.create(CAROL, json!({})).await;
    let ticket = table.ticket(CAROL, &hers).await;
    assert_http_status(
        connect_async(table.url(&id, &ticket)).await.unwrap_err(),
        401,
    );
    // A match that never existed is the same 404.
    table
        .api
        .get_as(ALICE, "/api/v1/matches/nope")
        .await
        .expect(404);
    table
        .api
        .post_as(ALICE, "/api/v1/matches/nope/join", "")
        .await
        .expect(404);
}

#[tokio::test]
async fn every_match_route_needs_a_token_except_the_socket_which_needs_a_ticket() {
    let table = Table::start().await;
    let id = table.create(ALICE, json!({})).await;
    let p = format!("/api/v1/matches/{id}");
    for (method, path, body) in [
        ("POST", "/api/v1/matches".to_string(), Some(r#"{}"#)),
        ("GET", p.clone(), None),
        ("POST", format!("{p}/join"), None),
        ("POST", format!("{p}/ticket"), None),
        ("POST", format!("{p}/review"), None),
    ] {
        let r = table.api.send(method.parse().unwrap(), &path, body).await;
        assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{method} {path}");
    }
}

#[tokio::test]
async fn a_page_from_another_site_cannot_open_the_socket() {
    let table = Table::start().await;
    let id = table.create(ALICE, json!({})).await;
    let ticket = table.ticket(ALICE, &id).await;

    let mut foreign = table.url(&id, &ticket).into_client_request().unwrap();
    foreign
        .headers_mut()
        .insert("origin", "http://evil.example".parse().unwrap());
    assert_http_status(connect_async(foreign).await.unwrap_err(), 403);

    // The same page, from this server's own origin, is let in.
    let ticket = table.ticket(ALICE, &id).await;
    let mut own = table.url(&id, &ticket).into_client_request().unwrap();
    own.headers_mut()
        .insert("origin", format!("http://{}", table.addr).parse().unwrap());
    connect_async(own)
        .await
        .expect("the board's own origin is let in");
}

#[tokio::test]
async fn an_oversized_message_closes_the_connection() {
    let table = Table::start().await;
    let (_, mut alice, _bob) = table.pair(json!({})).await;
    alice
        .send(Message::text("x".repeat(100_000)))
        .await
        .unwrap();
    let closed = tokio::time::timeout(Duration::from_secs(5), async {
        while let Some(m) = alice.next().await {
            if m.is_err() || matches!(m, Ok(Message::Close(_))) {
                return true;
            }
        }
        true
    })
    .await
    .expect("the server closed the connection");
    assert!(closed);
}

// ---------------------------------------------------------------------- without sign-in

#[tokio::test]
async fn with_sign_in_off_there_is_nobody_to_seat_so_matches_are_refused() {
    let mut cfg = config();
    cfg.auth = None;
    let table = Table::serve(cfg).await;
    let refused = table.api.post("/api/v1/matches", "{}").await.expect(409);
    assert!(
        refused["message"]
            .as_str()
            .unwrap()
            .contains("need sign-in")
    );
    table.api.get("/api/v1/matches/x").await.expect(409);
}

fn assert_http_status(error: tungstenite::Error, expected: u16) {
    match error {
        tungstenite::Error::Http(response) => assert_eq!(response.status().as_u16(), expected),
        other => panic!("expected an HTTP {expected} answer, got {other:?}"),
    }
}

// ---------------------------------------------------------------------- the documentation

#[tokio::test]
async fn the_api_documentation_lists_every_match_endpoint() {
    let table = Table::start().await;
    let docs = table.api.get("/api-docs/endpoints.json").await.expect(200);
    let all: Vec<serde_json::Value> = docs["groups"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|g| g["endpoints"].as_array().unwrap().clone())
        .collect();
    for path in [
        "/api/v1/matches",
        "/api/v1/matches/{id}",
        "/api/v1/matches/{id}/join",
        "/api/v1/matches/{id}/ticket",
        "/api/v1/matches/{id}/review",
        "/api/v1/matches/{id}/live",
    ] {
        assert!(
            all.iter().any(|e| e["path"] == path),
            "{path} is documented"
        );
    }
    let live = all
        .iter()
        .find(|e| e["path"] == "/api/v1/matches/{id}/live")
        .unwrap();
    assert!(live["text"].as_str().unwrap().contains("offerDraw"));
}
