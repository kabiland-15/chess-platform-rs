//! STOCKFISH_PATH is not set. The server must still start, say the engine is down, and keep every rule-only feature
//! working. Ported from the Java `NoEngineApiTest`.

mod common;

use std::sync::Arc;

use axum::http::Method;
use chess_server::engines;
use common::{Api, START, config, id_of, strings};
use serde_json::{Value, json};

fn api() -> Api {
    let config = config();
    Api::new(Arc::new(engines::build(&config)), &config)
}

// ---------------------------------------------------------------------- health

#[tokio::test]
async fn health_reports_the_engine_down_and_the_process_still_runs() {
    let health = api().get("/api/v1/health").await.expect(200);
    assert_eq!(health["status"], "DEGRADED");
    assert_eq!(health["engine"]["status"], "DOWN");
    let message = health["engine"]["message"].as_str().unwrap();
    assert!(message.contains("STOCKFISH_PATH"), "{message}");
    assert!(
        message.contains("export STOCKFISH_PATH=\"$(command -v stockfish)\""),
        "{message}"
    );
}

// ---------------------------------------------------------------------- PLAY without the engine

#[tokio::test]
async fn an_illegal_move_is_a_400_with_the_legal_moves_and_the_fen_does_not_change() {
    let api = api();
    let game = api.create_play("WHITE", 5).await;
    let id = id_of(&game);
    assert_eq!(game["fen"], START);

    let error = api
        .post(&format!("/api/v1/games/{id}/moves"), r#"{"uci":"e2e5"}"#)
        .await
        .expect(400);
    assert_eq!(error["status"], 400);
    assert!(error["message"].is_string());
    assert!(error["reasons"].is_array());
    assert_eq!(error["legalMoves"].as_array().unwrap().len(), 20);
    let legal = strings(&error["legalMoves"]);
    assert!(legal.contains(&"e2e4".into()) && legal.contains(&"g1f3".into()));

    let after = api.get_game(&id).await;
    assert_eq!(after["fen"], START);
    assert!(after["history"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn a_malformed_move_is_a_400_too() {
    let api = api();
    let id = id_of(&api.create_play("WHITE", 5).await);
    let path = format!("/api/v1/games/{id}/moves");
    api.post(&path, r#"{"uci":"banana"}"#).await.expect(400);
    api.post(&path, "{}").await.expect(400);
    api.post(&path, "not json").await.expect(400);
}

#[tokio::test]
async fn a_legal_move_when_the_engine_is_down_is_503_and_leaves_the_game_unchanged() {
    let api = api();
    let id = id_of(&api.create_play("WHITE", 0).await);
    let error = api
        .post(&format!("/api/v1/games/{id}/moves"), r#"{"uci":"e2e4"}"#)
        .await
        .expect(503);
    assert_eq!(error["status"], 503);
    assert!(
        error["message"]
            .as_str()
            .unwrap()
            .contains("STOCKFISH_PATH")
    );
    let game = api.get_game(&id).await;
    assert_eq!(game["fen"], START);
    assert!(game["history"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn playing_black_needs_the_engine_to_open_so_creation_is_503_and_nothing_is_stored() {
    api()
        .post(
            "/api/v1/games",
            r#"{"mode":"PLAY","humanColor":"BLACK","skillLevel":3}"#,
        )
        .await
        .expect(503);
}

#[tokio::test]
async fn a_new_play_game_reports_its_shape() {
    let reply = api()
        .post(
            "/api/v1/games",
            r#"{"mode":"PLAY","humanColor":"WHITE","skillLevel":7}"#,
        )
        .await;
    assert!(reply.header("location").starts_with("/api/v1/games/"));
    let game = reply.expect(201);
    assert_eq!(game["mode"], "PLAY");
    assert_eq!(game["turn"], "WHITE");
    assert_eq!(game["humanColor"], "WHITE");
    assert_eq!(game["skillLevel"], 7);
    assert_eq!(game["legalMoves"].as_array().unwrap().len(), 20);
    assert!(game["result"].is_null());
    assert!(game["lastEvaluation"].is_null());
    assert!(game["lines"].as_array().unwrap().is_empty());
    assert!(game["reasons"].as_array().unwrap().is_empty());
    assert_eq!(game["check"], false);
}

#[tokio::test]
async fn play_with_an_illegal_fen_is_422_with_reasons() {
    let error = api()
        .post(
            "/api/v1/games",
            r#"{"mode":"PLAY","fen":"4k3/8/8/8/8/8/8/8 w - - 0 1"}"#,
        )
        .await
        .expect(422);
    assert!(
        error["reasons"][0]
            .as_str()
            .unwrap()
            .contains("White needs exactly one king")
    );
}

#[tokio::test]
async fn play_with_a_malformed_fen_is_400() {
    let api = api();
    api.post("/api/v1/games", r#"{"mode":"PLAY","fen":"hello"}"#)
        .await
        .expect(400);
    api.post("/api/v1/games", r#"{"mode":"SANDBOX","fen":"hello"}"#)
        .await
        .expect(400);
}

#[tokio::test]
async fn skill_level_outside_zero_to_twenty_is_400() {
    let api = api();
    let error = api
        .post("/api/v1/games", r#"{"mode":"PLAY","skillLevel":21}"#)
        .await
        .expect(400);
    assert!(
        error["reasons"][0].as_str().unwrap().contains("skillLevel"),
        "{error}"
    );
    api.post("/api/v1/games", r#"{"mode":"PLAY","skillLevel":-1}"#)
        .await
        .expect(400);
    api.post("/api/v1/games", r#"{"mode":"CHESS960"}"#)
        .await
        .expect(400);
    api.post("/api/v1/games", "{}").await.expect(400);
}

#[tokio::test]
async fn unknown_fields_are_rejected() {
    let error = api()
        .post("/api/v1/games", r#"{"mode":"PLAY","colour":"WHITE"}"#)
        .await
        .expect(400);
    assert_eq!(error["message"], "The request body could not be read.");
}

#[tokio::test]
async fn resign_ends_a_play_game_and_blocks_further_moves() {
    let api = api();
    let id = id_of(&api.create_play("WHITE", 5).await);
    let resigned = api
        .post_empty(&format!("/api/v1/games/{id}/resign"))
        .await
        .expect(200);
    assert_eq!(resigned["result"]["outcome"], "BLACK_WIN");
    assert_eq!(resigned["result"]["reason"], "RESIGNATION");
    assert_eq!(resigned["result"]["score"], "0-1");
    api.post(&format!("/api/v1/games/{id}/moves"), r#"{"uci":"e2e4"}"#)
        .await
        .expect(409);
    api.post_empty(&format!("/api/v1/games/{id}/resign"))
        .await
        .expect(409);
    api.post_empty(&format!("/api/v1/games/{id}/undo"))
        .await
        .expect(409);
}

#[tokio::test]
async fn play_only_routes_are_refused_in_sandbox_and_the_reverse() {
    let api = api();
    let sandbox = id_of(&api.create_sandbox(Some(START)).await);
    api.post_empty(&format!("/api/v1/games/{sandbox}/resign"))
        .await
        .expect(409);

    let play = id_of(&api.create_play("WHITE", 5).await);
    api.post_empty(&format!("/api/v1/games/{play}/engine-move"))
        .await
        .expect(409);
    api.post(
        &format!("/api/v1/games/{play}/setup"),
        r#"{"pieces":[],"sideToMove":"WHITE"}"#,
    )
    .await
    .expect(409);
}

// ---------------------------------------------------------------------- SANDBOX

#[tokio::test]
async fn scholars_mate_in_the_sandbox_is_checkmate_and_a_white_win() {
    let api = api();
    let id = id_of(&api.create_sandbox(Some(START)).await);
    let mut last = Value::Null;
    for uci in ["e2e4", "e7e5", "d1h5", "b8c6", "f1c4", "g8f6", "h5f7"] {
        last = api.play(&id, uci).await;
    }
    assert_eq!(last["result"]["outcome"], "WHITE_WIN");
    assert_eq!(last["result"]["reason"], "CHECKMATE");
    assert_eq!(last["check"], true);
    assert_eq!(last["checkSquare"], "e8");
    assert!(last["legalMoves"].as_array().unwrap().is_empty());
    let history = last["history"].as_array().unwrap();
    let sans: Vec<&str> = history.iter().map(|h| h["san"].as_str().unwrap()).collect();
    assert_eq!(sans, ["e4", "e5", "Qh5", "Nc6", "Bc4", "Nf6", "Qxf7#"]);
    let ucis: Vec<&str> = history.iter().map(|h| h["uci"].as_str().unwrap()).collect();
    assert_eq!(
        ucis,
        ["e2e4", "e7e5", "d1h5", "b8c6", "f1c4", "g8f6", "h5f7"]
    );
    // the game is over: more moves are refused
    api.post(&format!("/api/v1/games/{id}/moves"), r#"{"uci":"a2a3"}"#)
        .await
        .expect(409);
}

#[tokio::test]
async fn sandbox_starts_empty_and_says_why_it_is_not_playable_yet() {
    let game = api().create_sandbox(None).await;
    assert_eq!(game["fen"], "8/8/8/8/8/8/8/8 w - - 0 1");
    assert!(game["skillLevel"].is_null());
    assert!(game["legalMoves"].as_array().unwrap().is_empty());
    assert_eq!(game["reasons"].as_array().unwrap().len(), 2);
    assert!(game["result"].is_null());
}

#[tokio::test]
async fn setup_of_a_white_pawn_on_e2_and_a_black_king_on_e8_round_trips_through_get() {
    let api = api();
    let id = id_of(&api.create_sandbox(None).await);
    let set = api
        .post(
            &format!("/api/v1/games/{id}/setup"),
            r#"{"pieces":[{"square":"e2","color":"WHITE","type":"p"},{"square":"e8","color":"BLACK","type":"k"}],
                "sideToMove":"BLACK",
                "castling":{"whiteKingSide":false,"whiteQueenSide":false,"blackKingSide":false,"blackQueenSide":false},
                "enPassant":null}"#,
        )
        .await
        .expect(200);
    let expected = "4k3/8/8/8/8/8/4P3/8 b - - 0 1";
    assert_eq!(set["fen"], expected);
    assert_eq!(set["turn"], "BLACK");
    assert_eq!(api.get_game(&id).await["fen"], expected);
    // not legal (no white king), but stored, with the reason
    assert!(
        set["reasons"][0]
            .as_str()
            .unwrap()
            .contains("White needs exactly one king")
    );
    assert!(set["legalMoves"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn setup_with_two_white_kings_is_stored_and_engine_move_is_422_with_a_reason() {
    let api = api();
    let id = id_of(&api.create_sandbox(None).await);
    let set = api
        .post(
            &format!("/api/v1/games/{id}/setup"),
            r#"{"pieces":[{"square":"e1","color":"WHITE","type":"k"},{"square":"a1","color":"WHITE","type":"k"},
                          {"square":"e8","color":"BLACK","type":"k"}],"sideToMove":"WHITE"}"#,
        )
        .await
        .expect(200);
    let fen = set["fen"].as_str().unwrap().to_string();
    assert_eq!(fen, "4k3/8/8/8/8/8/8/K3K3 w - - 0 1");

    let error = api
        .post_empty(&format!("/api/v1/games/{id}/engine-move"))
        .await
        .expect(422);
    assert_eq!(error["status"], 422);
    assert!(
        error["reasons"][0]
            .as_str()
            .unwrap()
            .contains("White needs exactly one king but has 2")
    );
    api.post(&format!("/api/v1/games/{id}/analysis"), "{}")
        .await
        .expect(422);
    api.post(&format!("/api/v1/games/{id}/moves"), r#"{"uci":"e1e2"}"#)
        .await
        .expect(422);

    // the board does not jump back
    let game = api.get_game(&id).await;
    assert_eq!(game["fen"], fen.as_str());
    assert!(!game["reasons"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn engine_move_on_a_legal_position_needs_the_engine() {
    let api = api();
    let id = id_of(&api.create_sandbox(Some(START)).await);
    let error = api
        .post_empty(&format!("/api/v1/games/{id}/engine-move"))
        .await
        .expect(503);
    assert!(
        error["message"]
            .as_str()
            .unwrap()
            .contains("STOCKFISH_PATH")
    );
    assert_eq!(api.get_game(&id).await["fen"], START);
}

#[tokio::test]
async fn setup_clears_the_move_list_and_a_move_continues_from_the_new_position() {
    let api = api();
    let id = id_of(&api.create_sandbox(Some(START)).await);
    api.play(&id, "e2e4").await;
    let set = api
        .post(
            &format!("/api/v1/games/{id}/setup"),
            r#"{"pieces":[{"square":"e1","color":"WHITE","type":"K"},{"square":"e8","color":"BLACK","type":"k"},
                          {"square":"a7","color":"WHITE","type":"p"}],"sideToMove":"WHITE"}"#,
        )
        .await
        .expect(200);
    assert!(set["history"].as_array().unwrap().is_empty());
    assert!(set["reasons"].as_array().unwrap().is_empty());
    let legal = strings(&set["legalMoves"]);
    for expected in ["a7a8q", "a7a8r", "a7a8b", "a7a8n", "e1e2"] {
        assert!(legal.contains(&expected.to_string()), "missing {expected}");
    }

    let moved = api.play(&id, "a7a8q").await;
    assert_eq!(moved["history"].as_array().unwrap().len(), 1);
    assert_eq!(moved["history"][0]["san"], "a8=Q+");
    assert_eq!(moved["check"], true);
    assert_eq!(moved["turn"], "BLACK");
    api.play(&id, "e8e7").await;
}

#[tokio::test]
async fn setup_rejects_bad_squares_types_and_overlaps() {
    let api = api();
    let id = id_of(&api.create_sandbox(None).await);
    let path = format!("/api/v1/games/{id}/setup");
    api.post(
        &path,
        r#"{"pieces":[{"square":"i9","color":"WHITE","type":"k"}],"sideToMove":"WHITE"}"#,
    )
    .await
    .expect(400);
    api.post(
        &path,
        r#"{"pieces":[{"square":"e1","color":"WHITE","type":"x"}],"sideToMove":"WHITE"}"#,
    )
    .await
    .expect(400);
    api.post(
        &path,
        r#"{"pieces":[{"square":"e1","color":"WHITE","type":"k"},{"square":"e1","color":"BLACK","type":"k"}],"sideToMove":"WHITE"}"#,
    )
    .await
    .expect(400);
    api.post(
        &path,
        r#"{"pieces":[],"sideToMove":"WHITE","enPassant":"z9"}"#,
    )
    .await
    .expect(400);
    api.post(&path, r#"{"pieces":[]}"#).await.expect(400);
}

#[tokio::test]
async fn castling_and_en_passant_from_setup_are_honoured_by_the_rules() {
    let api = api();
    let id = id_of(&api.create_sandbox(None).await);
    let set = api
        .post(
            &format!("/api/v1/games/{id}/setup"),
            r#"{"pieces":[{"square":"e1","color":"WHITE","type":"k"},{"square":"h1","color":"WHITE","type":"r"},
                          {"square":"e8","color":"BLACK","type":"k"},{"square":"d4","color":"WHITE","type":"p"},
                          {"square":"e4","color":"BLACK","type":"p"}],
                "sideToMove":"BLACK",
                "castling":{"whiteKingSide":true,"whiteQueenSide":false,"blackKingSide":false,"blackQueenSide":false},
                "enPassant":"d3"}"#,
        )
        .await
        .expect(200);
    assert_eq!(set["fen"], "4k3/8/8/8/3Pp3/8/8/4K2R b K d3 0 1");
    assert!(set["reasons"].as_array().unwrap().is_empty());
    assert!(strings(&set["legalMoves"]).contains(&"e4d3".to_string()));
}

#[tokio::test]
async fn impossible_castling_and_en_passant_setups_are_stored_with_reasons() {
    let api = api();
    let id = id_of(&api.create_sandbox(None).await);
    let set = api
        .post(
            &format!("/api/v1/games/{id}/setup"),
            r#"{"pieces":[{"square":"e1","color":"WHITE","type":"k"},{"square":"e8","color":"BLACK","type":"k"}],
                "sideToMove":"WHITE",
                "castling":{"whiteKingSide":true,"whiteQueenSide":false,"blackKingSide":false,"blackQueenSide":false},
                "enPassant":"e6"}"#,
        )
        .await
        .expect(200);
    let reasons = strings(&set["reasons"]);
    assert!(
        reasons.iter().any(|s| s.contains("Castling right K")),
        "{reasons:?}"
    );
    assert!(
        reasons.iter().any(|s| s.contains("en-passant square e6")),
        "{reasons:?}"
    );
}

#[tokio::test]
async fn sandbox_undo_takes_back_one_move_and_restores_the_fen() {
    let api = api();
    let id = id_of(&api.create_sandbox(Some(START)).await);
    let undo = format!("/api/v1/games/{id}/undo");
    api.post_empty(&undo).await.expect(409);
    api.play(&id, "e2e4").await;
    api.play(&id, "e7e5").await;
    let undone = api.post_empty(&undo).await.expect(200);
    assert_eq!(undone["history"].as_array().unwrap().len(), 1);
    assert_eq!(undone["turn"], "BLACK");
    let again = api.post_empty(&undo).await.expect(200);
    assert_eq!(again["fen"], START);
}

// ---------------------------------------------------------------------- errors, docs, CORS, static client

#[tokio::test]
async fn an_unknown_game_is_404_with_the_error_body() {
    let api = api();
    let calls = [
        api.get("/api/v1/games/nope").await,
        api.post("/api/v1/games/nope/moves", r#"{"uci":"e2e4"}"#)
            .await,
        api.post("/api/v1/games/nope/analysis", "{}").await,
        api.post_empty("/api/v1/games/nope/resign").await,
        api.post_empty("/api/v1/games/nope/engine-move").await,
        api.post_empty("/api/v1/games/nope/undo").await,
    ];
    for call in calls {
        let error = call.expect(404);
        assert_eq!(error["status"], 404);
        assert!(error["message"].is_string());
        assert!(error["reasons"].is_array());
    }
}

#[tokio::test]
async fn analysis_limits_are_enforced() {
    let api = api();
    let id = id_of(&api.create_sandbox(Some(START)).await);
    let path = format!("/api/v1/games/{id}/analysis");
    api.post(&path, r#"{"depth":26}"#).await.expect(400);
    api.post(&path, r#"{"depth":0}"#).await.expect(400);
    api.post(&path, r#"{"multipv":4}"#).await.expect(400);
    api.post(&path, r#"{"multipv":0}"#).await.expect(400);
    // within limits it gets as far as needing the engine
    api.post(&path, r#"{"depth":25,"multipv":3}"#)
        .await
        .expect(503);
    api.post_empty(&path).await.expect(503);
}

#[tokio::test]
async fn the_api_reference_is_served_and_shows_no_schemas() {
    let api = api();
    let page = api.get("/api-docs").await;
    assert_eq!(page.status, 200);
    assert!(page.body.contains("Chess API reference"));
    let doc = api.get("/api-docs/endpoints.json").await.expect(200);
    let listed: Vec<String> = doc["groups"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|g| g["endpoints"].as_array().unwrap().iter())
        .map(|e| e["path"].as_str().unwrap().to_string())
        .collect();
    for path in [
        "/api/v1/games",
        "/api/v1/games/{id}",
        "/api/v1/games/{id}/moves",
        "/api/v1/games/{id}/setup",
        "/api/v1/games/{id}/engine-move",
        "/api/v1/games/{id}/analysis",
        "/api/v1/games/{id}/resign",
        "/api/v1/games/{id}/undo",
        "/api/v1/health",
    ] {
        assert!(listed.iter().any(|p| p == path), "missing path {path}");
    }
    // Nothing that describes the shape of a body, and none of the names of the types behind them.
    let text = serde_json::to_string(&doc).unwrap();
    for hidden in [
        "schema",
        "components",
        "$ref",
        "properties",
        "GameView",
        "ErrorBody",
        "MeView",
        "MatchView",
        "PuzzleView",
        "HealthView",
        "Request\"",
        "openapi",
    ] {
        assert!(!text.contains(hidden), "the reference mentions {hidden}");
    }
    // The old ways in are gone.
    for gone in ["/v3/api-docs", "/swagger", "/swagger-ui/index.html"] {
        assert_eq!(api.get(gone).await.status, 404, "{gone}");
    }
}

#[tokio::test]
async fn cors_allows_localhost_and_refuses_other_origins() {
    let api = api();
    let allowed = api
        .send_with(
            Method::OPTIONS,
            "/api/v1/games",
            None,
            &[
                ("origin", "http://localhost:5173"),
                ("access-control-request-method", "POST"),
                ("access-control-request-headers", "content-type"),
            ],
        )
        .await;
    assert_eq!(allowed.status, 200);
    assert_eq!(
        allowed.header("access-control-allow-origin"),
        "http://localhost:5173"
    );

    let refused = api
        .send_with(
            Method::OPTIONS,
            "/api/v1/games",
            None,
            &[
                ("origin", "http://evil.example"),
                ("access-control-request-method", "POST"),
            ],
        )
        .await;
    assert_eq!(refused.status, 403);

    // a real request from a refused origin is refused too, and one from an allowed origin carries the header
    let evil = api
        .send_with(
            Method::GET,
            "/api/v1/health",
            None,
            &[("origin", "http://evil.example")],
        )
        .await;
    assert_eq!(evil.status, 403);
    let ok = api
        .send_with(
            Method::GET,
            "/api/v1/health",
            None,
            &[("origin", "http://127.0.0.1:3000")],
        )
        .await;
    assert_eq!(ok.status, 200);
    assert_eq!(
        ok.header("access-control-allow-origin"),
        "http://127.0.0.1:3000"
    );
}

#[tokio::test]
async fn the_reference_board_is_served_from_the_root() {
    let api = api();
    let root = api.get("/").await;
    assert_eq!(root.status, 200);
    assert!(root.body.contains("Chess"));
    assert!(root.header("content-type").starts_with("text/html"));
    assert_eq!(root.header("cache-control"), "no-store");
    assert!(api.get("/index.html").await.body.contains("Chess"));
    assert_eq!(api.get("/app.js").await.status, 200);
    assert_eq!(api.get("/style.css").await.status, 200);
}

#[tokio::test]
async fn every_api_call_gets_a_request_id() {
    let reply = api().get("/api/v1/health").await;
    assert_eq!(reply.header("x-request-id").len(), 8);
}

#[tokio::test]
async fn unknown_routes_and_wrong_methods_use_the_error_body_too() {
    let api = api();
    let missing = api.get("/api/v1/nope").await.expect(404);
    assert_eq!(missing["status"], 404);
    let wrong = api.get("/api/v1/games/x/moves").await.expect(405);
    assert_eq!(wrong["status"], 405);
    assert!(wrong["reasons"].is_array());
}

#[tokio::test]
async fn the_automatic_review_says_why_it_cannot_run_and_the_game_still_works() {
    let mut config = config();
    config.review.enabled = true;
    let api = Api::new(Arc::new(engines::build(&config)), &config);
    let id = id_of(&api.create_sandbox(Some(START)).await);

    let mut review = Value::Null;
    for _ in 0..500 {
        review = api.get_game(&id).await["review"].clone();
        if review["running"] == json!(false) {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert_eq!(review["running"], false);
    assert!(
        review["error"].as_str().unwrap().contains("STOCKFISH_PATH"),
        "{review}"
    );
    assert_eq!(review["analysed"], 0);

    // moving still works, and asks the review again
    api.play(&id, "e2e4").await;
    assert_eq!(
        api.get_game(&id).await["history"].as_array().unwrap().len(),
        1
    );
}
