//! Runs against a real Stockfish binary: `STOCKFISH_PATH` if it points at one, else the usual install locations. Each
//! test is skipped, and says so, when none is found. Ported from the Java `RealStockfishApiTest`.

mod common;

use std::os::unix::fs::PermissionsExt;
use std::sync::Arc;

use chess_core::{Position, START_FEN};
use chess_server::engines;
use common::{Api, config, id_of, strings};

fn stockfish() -> Option<String> {
    let mut candidates = Vec::new();
    if let Ok(env) = std::env::var("STOCKFISH_PATH")
        && !env.trim().is_empty()
    {
        candidates.push(env);
    }
    candidates.extend(
        [
            "/opt/homebrew/bin/stockfish",
            "/usr/local/bin/stockfish",
            "/usr/games/stockfish",
            "/usr/bin/stockfish",
        ]
        .map(String::from),
    );
    candidates.into_iter().find(|c| {
        std::fs::metadata(c).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    })
}

/// The API on top of a real engine, or `None` (with a note) when there is no Stockfish.
async fn api() -> Option<Api> {
    let Some(path) = stockfish() else {
        eprintln!("skipped: no Stockfish installed. Set STOCKFISH_PATH.");
        return None;
    };
    let mut config = config();
    config.engine.path = Some(path);
    config.engine.sandbox_depth = 8;
    let engine = Arc::new(engines::build(&config));
    engine.start().await.expect("Stockfish starts");
    Some(Api::new(engine, &config))
}

#[tokio::test]
async fn health_says_the_engine_answered_isready() {
    let Some(api) = api().await else { return };
    let health = api.get("/api/v1/health").await.expect(200);
    assert_eq!(health["status"], "UP");
    assert_eq!(health["engine"]["status"], "UP");
    assert!(
        health["engine"]["name"]
            .as_str()
            .unwrap()
            .to_lowercase()
            .contains("stockfish")
    );
}

#[tokio::test]
async fn analysis_of_the_standard_start_returns_san_lines_and_a_centipawn_score() {
    let Some(api) = api().await else { return };
    let id = id_of(&api.create_sandbox(Some(START_FEN)).await);
    let result = api
        .post(
            &format!("/api/v1/games/{id}/analysis"),
            r#"{"depth":10,"multipv":2}"#,
        )
        .await
        .expect(200);
    let lines = result["lines"].as_array().unwrap();
    assert!((1..=2).contains(&lines.len()));
    let best = &lines[0];
    assert!(!best["san"].as_array().unwrap().is_empty());
    let cp = best["cp"].as_i64().expect("a centipawn score");
    assert!((-150..=150).contains(&cp), "{cp}");
    assert!(best["mate"].is_null());
    let first = best["uci"][0].as_str().unwrap().to_string();
    assert!(Position::start().legal_moves().unwrap().contains(&first));
    assert_eq!(result["fen"], START_FEN);
}

#[tokio::test]
async fn play_at_skill_0_against_e2e4_returns_a_legal_black_reply_and_a_new_fen() {
    let Some(api) = api().await else { return };
    let id = id_of(&api.create_play("WHITE", 0).await);
    let after = api.play(&id, "e2e4").await;
    let history = after["history"].as_array().unwrap();
    assert_eq!(history.len(), 2);
    assert_eq!(history[0]["san"], "e4");
    let reply = history[1]["uci"].as_str().unwrap();
    let after_e4 = Position::start().play("e2e4").unwrap().after;
    assert!(
        after_e4.legal_moves().unwrap().contains(&reply.to_string()),
        "Black's reply must be legal in the position after e4: {reply}"
    );
    assert_eq!(
        history[1]["san"].as_str().unwrap(),
        after_e4.san(reply).unwrap()
    );
    let fen = after["fen"].as_str().unwrap();
    assert_ne!(fen, START_FEN);
    assert_ne!(fen, after_e4.fen());
    assert_eq!(fen, after_e4.play(reply).unwrap().after.fen());
    assert_eq!(after["turn"], "WHITE");
    assert_eq!(after["skillLevel"], 0);
}

#[tokio::test]
async fn playing_black_stockfish_opens_at_once() {
    let Some(api) = api().await else { return };
    let game = api.create_play("BLACK", 3).await;
    let history = game["history"].as_array().unwrap();
    assert_eq!(history.len(), 1);
    assert_eq!(game["turn"], "BLACK");
    let opening = history[0]["uci"].as_str().unwrap().to_string();
    assert!(Position::start().legal_moves().unwrap().contains(&opening));
}

#[tokio::test]
async fn engine_move_in_the_sandbox_appends_a_legal_move() {
    let Some(api) = api().await else { return };
    let id = id_of(&api.create_sandbox(Some(START_FEN)).await);
    let after = api
        .post_empty(&format!("/api/v1/games/{id}/engine-move"))
        .await
        .expect(200);
    let history = after["history"].as_array().unwrap();
    assert_eq!(history.len(), 1);
    let played = history[0]["uci"].as_str().unwrap().to_string();
    assert!(Position::start().legal_moves().unwrap().contains(&played));
    assert_eq!(after["turn"], "BLACK");
}

#[tokio::test]
async fn a_blunder_is_graded_as_a_blunder_and_the_fools_mate_is_found_as_mate() {
    let Some(api) = api().await else { return };
    // 1.f3 e5 2.g4?? Qh4# is a classic. Analyse the position where Black mates in one.
    let id = id_of(&api.create_sandbox(Some(START_FEN)).await);
    for uci in ["f2f3", "e7e5", "g2g4"] {
        api.play(&id, uci).await;
    }
    let result = api
        .post(&format!("/api/v1/games/{id}/analysis"), r#"{"depth":10}"#)
        .await
        .expect(200);
    // Black to move and mates in 1.
    assert_eq!(result["lines"][0]["mate"], -1);
    assert_eq!(result["lines"][0]["san"][0], "Qh4#");
    // White's last move (g4) gave away the game.
    assert_eq!(result["lastEvaluation"]["classification"], "Blunder");
    assert_eq!(result["lastEvaluation"]["perspective"], "WHITE");
}

#[tokio::test]
async fn the_automatic_review_grades_every_move_with_a_real_engine() {
    let Some(path) = stockfish() else {
        eprintln!("skipped: no Stockfish installed. Set STOCKFISH_PATH.");
        return;
    };
    let mut config = config();
    config.engine.path = Some(path);
    config.review.enabled = true;
    let engine = Arc::new(engines::build(&config));
    engine.start().await.expect("Stockfish starts");
    let api = Api::new(engine, &config);

    let id = id_of(&api.create_sandbox(Some(START_FEN)).await);
    for uci in ["f2f3", "e7e5", "g2g4", "d8h4"] {
        api.play(&id, uci).await;
    }
    let mut game = api.get_game(&id).await;
    for _ in 0..500 {
        if game["review"]["running"] == serde_json::json!(false) {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        game = api.get_game(&id).await;
    }
    assert_eq!(game["result"]["reason"], "CHECKMATE");
    assert_eq!(game["review"]["analysed"], 5);
    assert_eq!(game["review"]["total"], 5);
    assert_eq!(game["review"]["depth"], 10);
    let labels = strings(&serde_json::Value::Array(
        game["history"]
            .as_array()
            .unwrap()
            .iter()
            .map(|h| h["classification"].clone())
            .collect(),
    ));
    assert_eq!(labels.len(), 4);
    // 2.g4?? let Black mate in one, and Black played it.
    assert_eq!(labels[2], "Blunder", "{labels:?}");
    assert_eq!(labels[3], "Best", "{labels:?}");
}

/// The coach on a real engine: the fool's mate (1.f3 e5 2.g4 Qh4#) analysed by the worker through the real adapter. White's
/// second move is a blunder, the position after the mate is not searched, and the result is what the API shows.
#[tokio::test]
async fn the_coach_finds_the_blunder_in_a_fools_mate() {
    use chess_server::auth::Auth;
    use chess_server::coach::{CoachStore, RunOutcome, Worker};
    use chess_server::coach_engine::EngineEvals;
    use chess_server::config::AuthMode;
    use chess_server::startup::worker_config;
    use chess_server::store::*;
    use chess_server::{AppState, router};
    use chrono::{Duration, Utc};

    let Some(path) = stockfish() else {
        eprintln!("skipped: no Stockfish installed. Set STOCKFISH_PATH.");
        return;
    };
    let mut config = config();
    config.engine.path = Some(path);
    config.auth = Some(AuthMode::Dev);
    config.coach.min_plies = 4;
    config.coach.depth = 10;
    let engine = Arc::new(engines::build(&config));

    let store = Arc::new(MemoryStore::new());
    let finished = Utc::now().naive_utc() - Duration::hours(1);
    let moves: Vec<MoveRec> = ["f2f3", "e7e5", "g2g4", "d8h4"]
        .iter()
        .map(|m| MoveRec {
            uci: m.to_string(),
            san: String::new(),
            class: None,
            think_ms: None,
        })
        .collect();
    store
        .save_match(&MatchRecord {
            id: "fool".into(),
            instance: "main".into(),
            status: "FINISHED".into(),
            initial_ms: None,
            increment_ms: None,
            white: Some(SeatRec {
                subject: "alice".into(),
                name: "alice".into(),
            }),
            black: Some(SeatRec {
                subject: "bob".into(),
                name: "bob".into(),
            }),
            start_fen: START_FEN.into(),
            moves,
            result: Some(ResultRec {
                outcome: "BLACK_WINS".into(),
                reason: "CHECKMATE".into(),
            }),
            white_ms: 0,
            black_ms: 0,
            running: None,
            draw_offer: None,
            seq: 1,
            created_at: finished - Duration::minutes(5),
            updated_at: finished,
            finished_at: Some(finished),
        })
        .await
        .unwrap();

    let worker = Worker::new(
        "real",
        store.clone() as Arc<dyn CoachStore>,
        Arc::new(EngineEvals::new(engine.clone(), "stockfish")),
        worker_config(&config),
    );
    assert_eq!(worker.discover().await.unwrap(), 1);
    assert!(matches!(
        worker.run_one().await.unwrap(),
        RunOutcome::Analysed { .. }
    ));
    engine.close().await;

    let state = AppState::with_store(
        &config,
        Arc::new(engines::build(&config)),
        Auth::for_mode(AuthMode::Dev, None),
        store.clone(),
        Arc::new(StoreStatus::new("TEST")),
    )
    .with_coach(store);
    let api = Api::from_router(router(state, &config));
    let game = api
        .get_as("dev-alice", "/api/v1/coach/games/match/fool")
        .await
        .expect(200);
    assert_eq!(game["status"], "DONE", "{game}");
    assert_eq!(
        game["summary"]["white"]["blunders"], 1,
        "2.g4 allowed mate in one: {game}"
    );
    assert_eq!(game["summary"]["black"]["blunders"], 0, "{game}");
    let evals = game["evals"].as_array().unwrap();
    assert_eq!(evals.len(), 5);
    assert_eq!(evals[4]["d"], 0, "the mated position needed no search");
    assert!(
        evals[4]["v"].as_i64().unwrap() < -90_000,
        "White is mated: {game}"
    );

    // The coach's findings: 2.g4 allowed Qh4#, and the real engine's own reply is the mating move.
    let found = api
        .get_as("dev-alice", "/api/v1/coach/games/match/fool/findings")
        .await
        .expect(200);
    let g4 = found["findings"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["san"] == "g4")
        .expect("2.g4 is a finding");
    assert_eq!(g4["grade"], "Blunder");
    let mate = g4["tags"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["motif"] == "mate")
        .expect("a mate tag");
    assert_eq!(
        (mate["role"].as_str(), mate["move"].as_str()),
        (Some("ALLOWED"), Some("Qh4#")),
        "{mate}"
    );
    assert!(
        mate["score"].as_u64().unwrap() >= 90,
        "a verified mate in one: {mate}"
    );
}
