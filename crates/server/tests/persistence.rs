//! Restarts, and a database that goes away. A "restart" here is a brand-new server state built over the same store, which
//! is all that survives a real restart. Every scenario runs on the in-memory store, and on MySQL when
//! `CHESS_TEST_DATABASE_URL` is set.

mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use chess_server::auth::Auth;
use chess_server::config::AuthMode;
use chess_server::matches::Action;
use chess_server::store::*;
use chess_server::{AppState, Config, router};
use chrono::{NaiveDate, NaiveDateTime};
use common::{Api, ScriptedEngine, config};
use serde_json::{Value, json};

const ALICE: &str = "dev-alice";
const BOB: &str = "dev-bob";

/// A server instance name: at most 12 lower-case letters and digits, like a real one.
fn instance_name() -> String {
    format!("t{}", &uuid::Uuid::new_v4().simple().to_string()[..8])
}

/// One server "process": its own memory, the shared store.
struct Server {
    state: AppState,
    api: Api,
}

fn boot(config: &Config, store: &Arc<dyn Store>, status: &Arc<StoreStatus>) -> Server {
    let state = AppState::with_store(
        config,
        ScriptedEngine::new(),
        Auth::for_mode(AuthMode::Dev, None),
        store.clone(),
        status.clone(),
    );
    let api = Api::from_router(router(state.clone(), config));
    Server { state, api }
}

fn test_config(instance: &str) -> Config {
    let mut c = config();
    c.auth = Some(AuthMode::Dev);
    c.instance_id = instance.to_string();
    c
}

async fn mysql() -> Option<Arc<dyn Store>> {
    let url = std::env::var("CHESS_TEST_DATABASE_URL").ok()?;
    let store = MySqlStore::connect(&DatabaseSettings {
        url,
        max_connections: 10,
        acquire_timeout: Duration::from_secs(10),
    })
    .await
    .expect("the test database is reachable");
    store.migrate().await.unwrap();
    Some(Arc::new(store))
}

fn mv(uci: &str, ply: usize) -> Action {
    Action::Move {
        uci: uci.into(),
        ply,
    }
}

// ---------------------------------------------------------------------- scenarios

async fn a_live_match_survives_a_restart(store: Arc<dyn Store>) {
    let instance = instance_name();
    let config = test_config(&instance);
    let status = Arc::new(StoreStatus::new("TEST"));
    let before = boot(&config, &store, &status);

    let made = before
        .api
        .post_as(
            ALICE,
            "/api/v1/matches",
            r#"{"timeControl":{"initialSeconds":300,"incrementSeconds":3},"color":"WHITE"}"#,
        )
        .await
        .expect(201);
    let id = made["id"].as_str().unwrap().to_string();
    assert!(
        id.starts_with(&format!("{instance}-")),
        "the id starts with the instance that runs the match: {id}"
    );
    before
        .api
        .post_as(BOB, &format!("/api/v1/matches/{id}/join"), "")
        .await
        .expect(200);

    let handle = before.state.matches.find(&id).await.unwrap().unwrap();
    for (who, uci, ply) in [
        ("alice", "e2e4", 0),
        ("bob", "e7e5", 1),
        ("alice", "g1f3", 2),
        ("bob", "b8c6", 3),
    ] {
        handle.act(who, mv(uci, ply)).await.unwrap();
    }
    handle.act("bob", Action::OfferDraw).await.unwrap();
    before.state.matches.flush().await;

    // The server restarts.
    drop(before);
    let after = boot(&config, &store, &status);
    assert_eq!(
        after.state.matches.recover().await.unwrap(),
        1,
        "the live match comes back"
    );

    let view = after
        .api
        .get_as(ALICE, &format!("/api/v1/matches/{id}"))
        .await
        .expect(200);
    assert_eq!(view["status"], "IN_PROGRESS");
    assert_eq!(view["humanColor"], "WHITE");
    assert_eq!(view["white"]["subject"], "alice");
    assert_eq!(view["black"]["subject"], "bob");
    assert_eq!(view["history"].as_array().unwrap().len(), 4);
    assert_eq!(view["history"][2]["san"], "Nf3");
    assert_eq!(
        view["timeControl"],
        json!({"initialSeconds": 300, "incrementSeconds": 3})
    );
    // 300 s, plus the 3 s increment White earned by moving (Nf3) with its clock running. The time the server was down is
    // not charged to anybody. White's clock does run again from the moment the match is back, so a few milliseconds
    // (more on a busy machine) may already have gone by: never more than a second's worth here.
    let white = view["clocks"]["whiteMillis"].as_u64().unwrap();
    assert!(
        (302_000..=303_000).contains(&white),
        "no time was lost while the server was down: {white}"
    );
    assert_eq!(
        view["clocks"]["running"], "WHITE",
        "White is on the move, so White's clock runs again"
    );
    assert_eq!(
        view["opponentConnected"], false,
        "nobody is connected until they come back"
    );
    assert_eq!(
        view["canClaimAbandon"], false,
        "the grace period starts from now"
    );
    assert_eq!(
        view["legalMoves"].as_array().unwrap().len(),
        27,
        "the board is in the right position (27 is what Stockfish counts too)"
    );
    assert_eq!(
        view["drawOffer"], "BLACK",
        "an open draw offer is still open"
    );

    // They come back and carry on from where they were.
    let handle = after.state.matches.find(&id).await.unwrap().unwrap();
    let _alice = handle.attach("alice").await.unwrap();
    let _bob = handle.attach("bob").await.unwrap();
    handle.act("alice", mv("f1c4", 4)).await.unwrap();
    handle.act("bob", Action::Resign).await.unwrap();
    after.state.matches.flush().await;

    // Another restart: this time the match is over, so nothing is brought back, but it can still be read.
    drop(after);
    let later = boot(&config, &store, &status);
    assert_eq!(later.state.matches.recover().await.unwrap(), 0);
    let done = later
        .api
        .get_as(BOB, &format!("/api/v1/matches/{id}"))
        .await
        .expect(200);
    assert_eq!(done["status"], "FINISHED");
    assert_eq!(done["result"]["reason"], "RESIGNATION");
    assert_eq!(done["result"]["outcome"], "WHITE_WIN");
    assert_eq!(done["history"].as_array().unwrap().len(), 5);
    assert_eq!(done["humanColor"], "BLACK");
    // Strangers still get nothing, and it can be analysed.
    later
        .api
        .get_as("dev-carol", &format!("/api/v1/matches/{id}"))
        .await
        .expect(404);
    let board = later
        .api
        .post_as(ALICE, &format!("/api/v1/matches/{id}/review"), "")
        .await
        .expect(201);
    assert_eq!(board["history"].as_array().unwrap().len(), 5);
}

async fn an_unaccepted_invitation_survives_a_restart(store: Arc<dyn Store>) {
    let instance = instance_name();
    let config = test_config(&instance);
    let status = Arc::new(StoreStatus::new("TEST"));
    let before = boot(&config, &store, &status);
    let made = before
        .api
        .post_as(ALICE, "/api/v1/matches", r#"{"color":"BLACK"}"#)
        .await
        .expect(201);
    let id = made["id"].as_str().unwrap().to_string();
    before.state.matches.flush().await;
    drop(before);

    let after = boot(&config, &store, &status);
    assert_eq!(after.state.matches.recover().await.unwrap(), 1);
    // The link still works for the friend.
    let joined = after
        .api
        .post_as(BOB, &format!("/api/v1/matches/{id}/join"), "")
        .await
        .expect(200);
    assert_eq!(joined["status"], "IN_PROGRESS");
    assert_eq!(joined["white"]["subject"], "bob");
    assert_eq!(joined["black"]["subject"], "alice");
}

async fn a_live_match_of_another_instance_is_not_run_here(store: Arc<dyn Store>) {
    let status = Arc::new(StoreStatus::new("TEST"));
    let owner_config = test_config(&instance_name());
    let owner = boot(&owner_config, &store, &status);
    let made = owner
        .api
        .post_as(ALICE, "/api/v1/matches", "{}")
        .await
        .expect(201);
    let id = made["id"].as_str().unwrap().to_string();
    owner.state.matches.flush().await;

    // A second instance must not start a second copy of the clock.
    let other = boot(&test_config(&instance_name()), &store, &status);
    other
        .api
        .get_as(ALICE, &format!("/api/v1/matches/{id}"))
        .await
        .expect(404);
    other
        .api
        .post_as(BOB, &format!("/api/v1/matches/{id}/join"), "")
        .await
        .expect(404);
    assert_eq!(other.state.matches.recover().await.unwrap(), 0);
    // The owner still has it.
    owner
        .api
        .get_as(ALICE, &format!("/api/v1/matches/{id}"))
        .await
        .expect(200);

    // Once it is over, any instance can show it.
    owner
        .api
        .post_as(BOB, &format!("/api/v1/matches/{id}/join"), "")
        .await
        .expect(200);
    let handle = owner.state.matches.find(&id).await.unwrap().unwrap();
    handle.act("alice", Action::Abort).await.unwrap();
    owner.state.matches.flush().await;
    let seen = other
        .api
        .get_as(ALICE, &format!("/api/v1/matches/{id}"))
        .await
        .expect(200);
    assert_eq!(seen["status"], "ABORTED");
}

async fn games_survive_a_restart_and_stay_private(store: Arc<dyn Store>) {
    let config = test_config(&instance_name());
    let status = Arc::new(StoreStatus::new("TEST"));
    let before = boot(&config, &store, &status);

    let game = before
        .api
        .post_as(ALICE, "/api/v1/games", r#"{"mode":"SANDBOX"}"#)
        .await
        .expect(201);
    let id = game["id"].as_str().unwrap().to_string();
    before
        .api
        .post_as(
            ALICE,
            &format!("/api/v1/games/{id}/setup"),
            &json!({"pieces":[
                {"square":"e1","color":"WHITE","type":"k"},{"square":"e8","color":"BLACK","type":"k"},
                {"square":"a2","color":"WHITE","type":"p"}], "sideToMove":"WHITE"}).to_string(),
        )
        .await
        .expect(200);
    let moved = before
        .api
        .post_as(
            ALICE,
            &format!("/api/v1/games/{id}/moves"),
            r#"{"uci":"a2a4"}"#,
        )
        .await
        .expect(200);
    assert_eq!(moved["history"].as_array().unwrap().len(), 1);
    let play = before
        .api
        .post_as(
            ALICE,
            "/api/v1/games",
            r#"{"mode":"PLAY","humanColor":"WHITE"}"#,
        )
        .await
        .expect(201);
    let play_id = play["id"].as_str().unwrap().to_string();
    before
        .api
        .post_as(ALICE, &format!("/api/v1/games/{play_id}/resign"), "")
        .await
        .expect(200);

    drop(before);
    let after = boot(&config, &store, &status);
    let g = after
        .api
        .get_as(ALICE, &format!("/api/v1/games/{id}"))
        .await
        .expect(200);
    assert_eq!(g["fen"], moved["fen"]);
    assert_eq!(g["startFen"], moved["startFen"]);
    assert_eq!(g["history"][0]["san"], "a4");
    assert_eq!(g["history"][0]["fen"], moved["history"][0]["fen"]);
    assert_eq!(g["mode"], "SANDBOX");
    // Taking the move back works on the game that was read from the database.
    let undone = after
        .api
        .post_as(ALICE, &format!("/api/v1/games/{id}/undo"), "")
        .await
        .expect(200);
    assert_eq!(undone["history"].as_array().unwrap().len(), 0);

    let resigned = after
        .api
        .get_as(ALICE, &format!("/api/v1/games/{play_id}"))
        .await
        .expect(200);
    assert_eq!(resigned["result"]["reason"], "RESIGNATION");
    assert_eq!(resigned["result"]["outcome"], "BLACK_WIN");
    assert_eq!(resigned["humanColor"], "WHITE");

    // Still private, and after yet another restart the undo is remembered.
    after
        .api
        .get_as(BOB, &format!("/api/v1/games/{id}"))
        .await
        .expect(404);
    drop(after);
    let again = boot(&config, &store, &status);
    let g = again
        .api
        .get_as(ALICE, &format!("/api/v1/games/{id}"))
        .await
        .expect(200);
    assert_eq!(g["history"].as_array().unwrap().len(), 0);
    again
        .api
        .get_as(BOB, &format!("/api/v1/games/{id}"))
        .await
        .expect(404);
}

// ---------------------------------------------------------------------- a database that goes away

/// A store that fails on demand, otherwise the in-memory one.
struct Flaky {
    inner: MemoryStore,
    down: AtomicBool,
}

impl Flaky {
    fn check(&self) -> StoreResult<()> {
        if self.down.load(Ordering::SeqCst) {
            Err(StoreError::Unavailable("connection refused".into()))
        } else {
            Ok(())
        }
    }
}

#[async_trait]
impl Store for Flaky {
    async fn ping(&self) -> StoreResult<()> {
        self.check()
    }
    async fn insert_game(&self, g: &GameRecord) -> StoreResult<()> {
        self.check()?;
        self.inner.insert_game(g).await
    }
    async fn update_game(&self, g: &GameRecord) -> StoreResult<u64> {
        self.check()?;
        self.inner.update_game(g).await
    }
    async fn load_game(&self, id: &str) -> StoreResult<Option<GameRecord>> {
        self.check()?;
        self.inner.load_game(id).await
    }
    async fn save_match(&self, m: &MatchRecord) -> StoreResult<()> {
        self.check()?;
        self.inner.save_match(m).await
    }
    async fn load_match(&self, id: &str) -> StoreResult<Option<MatchRecord>> {
        self.check()?;
        self.inner.load_match(id).await
    }
    async fn live_matches(&self, i: &str) -> StoreResult<Vec<MatchRecord>> {
        self.check()?;
        self.inner.live_matches(i).await
    }
    async fn users_due(&self, t: NaiveDate, n: NaiveDateTime, l: u32) -> StoreResult<Vec<String>> {
        self.check()?;
        self.inner.users_due(t, n, l).await
    }
    async fn claim_run(&self, s: &str, t: NaiveDate, n: NaiveDateTime) -> StoreResult<bool> {
        self.check()?;
        self.inner.claim_run(s, t, n).await
    }
    async fn finish_run(&self, s: &str, o: &RunOutcome, n: NaiveDateTime) -> StoreResult<()> {
        self.check()?;
        self.inner.finish_run(s, o, n).await
    }
    async fn release_run(&self, s: &str, m: &str, n: NaiveDateTime) -> StoreResult<()> {
        self.check()?;
        self.inner.release_run(s, m, n).await
    }
    async fn unscanned_sources(
        &self,
        s: &str,
        n: NaiveDateTime,
        l: u32,
    ) -> StoreResult<Vec<SourceGame>> {
        self.check()?;
        self.inner.unscanned_sources(s, n, l).await
    }
    async fn mark_scanned(
        &self,
        s: &str,
        k: &str,
        i: &str,
        f: u32,
        n: NaiveDateTime,
    ) -> StoreResult<()> {
        self.check()?;
        self.inner.mark_scanned(s, k, i, f, n).await
    }
    async fn load_settings(&self, s: &str) -> StoreResult<Option<SettingsRecord>> {
        self.check()?;
        self.inner.load_settings(s).await
    }
    async fn save_settings(&self, r: &SettingsRecord) -> StoreResult<()> {
        self.check()?;
        self.inner.save_settings(r).await
    }
    async fn insert_puzzles(&self, p: &[PuzzleRecord]) -> StoreResult<u32> {
        self.check()?;
        self.inner.insert_puzzles(p).await
    }
    async fn next_puzzle(&self, s: &str) -> StoreResult<Option<PuzzleRecord>> {
        self.check()?;
        self.inner.next_puzzle(s).await
    }
    async fn get_puzzle(&self, id: &str) -> StoreResult<Option<PuzzleRecord>> {
        self.check()?;
        self.inner.get_puzzle(id).await
    }
    async fn save_puzzle_progress(
        &self,
        id: &str,
        s: &str,
        a: u32,
        t: Option<NaiveDateTime>,
    ) -> StoreResult<()> {
        self.check()?;
        self.inner.save_puzzle_progress(id, s, a, t).await
    }
    async fn list_puzzles(
        &self,
        s: &str,
        st: Option<&str>,
        l: u32,
    ) -> StoreResult<Vec<PuzzleRecord>> {
        self.check()?;
        self.inner.list_puzzles(s, st, l).await
    }
    async fn puzzle_summary(&self, s: &str) -> StoreResult<PuzzleSummary> {
        self.check()?;
        self.inner.puzzle_summary(s).await
    }
}

#[tokio::test]
async fn when_the_database_goes_away_games_carry_on_and_catch_up() {
    let flaky = Arc::new(Flaky {
        inner: MemoryStore::new(),
        down: AtomicBool::new(false),
    });
    let store: Arc<dyn Store> = flaky.clone();
    let status = Arc::new(StoreStatus::new("TEST"));
    let server = boot(&test_config("main"), &store, &status);

    let health = server.api.get("/api/v1/health").await.expect(200);
    assert_eq!(health["database"]["status"], "UP");
    assert_eq!(health["status"], "UP");

    let game = server
        .api
        .post_as(ALICE, "/api/v1/games", r#"{"mode":"SANDBOX"}"#)
        .await
        .expect(201);
    let id = game["id"].as_str().unwrap().to_string();

    // The database goes away.
    flaky.down.store(true, Ordering::SeqCst);
    let health = server.api.get("/api/v1/health").await.expect(200);
    assert_eq!(health["database"]["status"], "DOWN");
    assert_eq!(health["status"], "DEGRADED");

    // A game already in memory carries on: the move is played and the player is not told off for the database's trouble.
    let moved = server.api.post_as(ALICE, &format!("/api/v1/games/{id}/setup"), r#"{"pieces":[{"square":"e1","color":"WHITE","type":"k"},{"square":"e8","color":"BLACK","type":"k"},{"square":"a2","color":"WHITE","type":"p"}],"sideToMove":"WHITE"}"#).await;
    moved.expect(200);
    let moved = server
        .api
        .post_as(
            ALICE,
            &format!("/api/v1/games/{id}/moves"),
            r#"{"uci":"a2a4"}"#,
        )
        .await
        .expect(200);
    assert_eq!(moved["history"].as_array().unwrap().len(), 1);

    // A new game cannot be made: it would be lost at the next restart. That is said plainly, with a Retry-After.
    let refused = server
        .api
        .post_as(ALICE, "/api/v1/games", r#"{"mode":"SANDBOX"}"#)
        .await;
    assert_eq!(refused.header("retry-after"), "5");
    let body = refused.expect(503);
    assert!(
        body["message"]
            .as_str()
            .unwrap()
            .contains("database is not available")
    );
    assert!(
        !body["message"].as_str().unwrap().contains("refused"),
        "the internal detail is not shown"
    );

    // A game that is not in memory cannot be read.
    server.state.games_repository.sweep(-1);
    server
        .api
        .get_as(ALICE, &format!("/api/v1/games/{id}"))
        .await
        .expect(503);

    // The database comes back. Nothing was written meanwhile, but the next change writes the whole game.
    flaky.down.store(false, Ordering::SeqCst);
    let health = server.api.get("/api/v1/health").await.expect(200);
    assert_eq!(health["database"]["status"], "UP");
}

#[tokio::test]
async fn a_game_played_while_the_database_was_away_is_saved_by_its_next_change() {
    let flaky = Arc::new(Flaky {
        inner: MemoryStore::new(),
        down: AtomicBool::new(false),
    });
    let store: Arc<dyn Store> = flaky.clone();
    let status = Arc::new(StoreStatus::new("TEST"));
    let config = test_config("main");
    let server = boot(&config, &store, &status);
    let id = server
        .api
        .post_as(ALICE, "/api/v1/games", r#"{"mode":"SANDBOX"}"#)
        .await
        .expect(201)["id"]
        .as_str()
        .unwrap()
        .to_string();
    server.api.post_as(ALICE, &format!("/api/v1/games/{id}/setup"), r#"{"pieces":[{"square":"e1","color":"WHITE","type":"k"},{"square":"e8","color":"BLACK","type":"k"},{"square":"a2","color":"WHITE","type":"p"},{"square":"h7","color":"BLACK","type":"p"}],"sideToMove":"WHITE"}"#).await.expect(200);

    flaky.down.store(true, Ordering::SeqCst);
    server
        .api
        .post_as(
            ALICE,
            &format!("/api/v1/games/{id}/moves"),
            r#"{"uci":"a2a4"}"#,
        )
        .await
        .expect(200);
    flaky.down.store(false, Ordering::SeqCst);
    server
        .api
        .post_as(
            ALICE,
            &format!("/api/v1/games/{id}/moves"),
            r#"{"uci":"h7h5"}"#,
        )
        .await
        .expect(200);

    drop(server);
    let after = boot(&config, &store, &status);
    let g = after
        .api
        .get_as(ALICE, &format!("/api/v1/games/{id}"))
        .await
        .expect(200);
    let moves: Vec<&str> = g["history"]
        .as_array()
        .unwrap()
        .iter()
        .map(|h| h["uci"].as_str().unwrap())
        .collect();
    assert_eq!(
        moves,
        ["a2a4", "h7h5"],
        "the move made during the outage was saved with the next one"
    );
}

// ---------------------------------------------------------------------- the runs

#[tokio::test]
async fn memory_a_live_match_survives_a_restart() {
    a_live_match_survives_a_restart(Arc::new(MemoryStore::new())).await;
}
#[tokio::test]
async fn mysql_a_live_match_survives_a_restart() {
    if let Some(store) = mysql().await {
        a_live_match_survives_a_restart(store).await;
    }
}
#[tokio::test]
async fn memory_an_unaccepted_invitation_survives_a_restart() {
    an_unaccepted_invitation_survives_a_restart(Arc::new(MemoryStore::new())).await;
}
#[tokio::test]
async fn mysql_an_unaccepted_invitation_survives_a_restart() {
    if let Some(store) = mysql().await {
        an_unaccepted_invitation_survives_a_restart(store).await;
    }
}
#[tokio::test]
async fn memory_a_live_match_of_another_instance_is_not_run_here() {
    a_live_match_of_another_instance_is_not_run_here(Arc::new(MemoryStore::new())).await;
}
#[tokio::test]
async fn mysql_a_live_match_of_another_instance_is_not_run_here() {
    if let Some(store) = mysql().await {
        a_live_match_of_another_instance_is_not_run_here(store).await;
    }
}
#[tokio::test]
async fn memory_games_survive_a_restart_and_stay_private() {
    games_survive_a_restart_and_stay_private(Arc::new(MemoryStore::new())).await;
}
#[tokio::test]
async fn mysql_games_survive_a_restart_and_stay_private() {
    if let Some(store) = mysql().await {
        games_survive_a_restart_and_stay_private(store).await;
    }
}

#[allow(dead_code)]
fn _json_is_used(_: Value) {}
