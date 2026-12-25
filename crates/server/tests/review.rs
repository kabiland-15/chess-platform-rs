//! The automatic analysis of every move, with a scripted engine so the scores are known in advance. The review runs in
//! the background, so each test waits until the game says it is no longer running. Ported from the Java `ReviewApiTest`.

mod common;

use std::sync::Arc;
use std::time::{Duration, Instant};

use chess_core::{Position, START_FEN, Score};
use common::{Api, ScriptedEngine, config, id_of};
use engine::{Lane, SearchLimit};
use serde_json::{Value, json};

fn setup() -> (Api, Arc<ScriptedEngine>) {
    let engine = ScriptedEngine::new();
    let mut config = config();
    config.review.enabled = true;
    (Api::new(engine.clone(), &config), engine)
}

/// Waits until the background review of the game has finished, then returns the game.
async fn await_review(api: &Api, id: &str) -> Value {
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        let game = api.get_game(id).await;
        if game["review"]["running"] == json!(false) {
            return game;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("The review of game {id} did not finish within 10 s.");
}

// ---------------------------------------------------------------------- what gets searched

#[tokio::test]
async fn every_position_is_searched_on_the_review_lane_at_depth_10_with_one_line() {
    let (api, engine) = setup();
    let id = id_of(&api.create_play("WHITE", 5).await);
    api.play(&id, "e2e4").await;
    let game = await_review(&api, &id).await;

    assert_eq!(game["history"].as_array().unwrap().len(), 2);
    let review = &game["review"];
    assert_eq!(review["positions"].as_array().unwrap().len(), 3); // the start and one after each move
    assert_eq!(review["analysed"], 3);
    assert_eq!(review["total"], 3);
    assert_eq!(review["depth"], 10);
    assert!(review["error"].is_null());
    for position in review["positions"].as_array().unwrap() {
        assert_eq!(position["line"]["multipv"], 1);
    }

    let searches = engine.requests_on(Lane::Review);
    assert_eq!(searches.len(), 3);
    for search in searches {
        assert_eq!(search.limit, SearchLimit::Depth(10));
        assert_eq!(search.multi_pv, 1);
        assert_eq!(search.skill_level, 20);
    }
}

#[tokio::test]
async fn the_response_to_a_move_already_says_the_review_is_running_and_progress_can_be_watched() {
    let (api, engine) = setup();
    engine.set_review_delay(150); // slow enough to look at it half way
    let id = id_of(&api.create_play("WHITE", 5).await);
    let after = api.play(&id, "e2e4").await;
    // A client that sees running=true knows to ask again. It is set before the move's answer is sent.
    assert_eq!(after["review"]["running"], true);
    assert_eq!(after["review"]["total"], 3);
    assert!(after["review"]["analysed"].as_u64().unwrap() < 3);

    let done = await_review(&api, &id).await;
    assert_eq!(done["review"]["analysed"], 3);
    assert_eq!(done["review"]["running"], false);
}

#[tokio::test]
async fn a_move_made_while_the_review_runs_is_picked_up_by_the_same_pass() {
    let (api, engine) = setup();
    engine.set_review_delay(100);
    let id = id_of(&api.create_sandbox(Some(START_FEN)).await);
    api.play(&id, "e2e4").await; // the review of the start position is still going
    api.play(&id, "e7e5").await;
    api.play(&id, "g1f3").await;
    let game = await_review(&api, &id).await;
    assert_eq!(game["review"]["analysed"], 4);
    assert_eq!(game["review"]["total"], 4);
    for entry in game["history"].as_array().unwrap() {
        assert!(!entry["classification"].is_null());
    }
    assert_eq!(
        engine.requests_on(Lane::Review).len(),
        4,
        "each position exactly once"
    );
}

#[tokio::test]
async fn positions_already_searched_are_not_searched_again() {
    let (api, engine) = setup();
    let id = id_of(&api.create_play("WHITE", 5).await);
    api.play(&id, "e2e4").await;
    await_review(&api, &id).await;
    assert_eq!(engine.requests_on(Lane::Review).len(), 3);

    // The next move adds two positions. Only those are searched.
    let reply = api.get_game(&id).await["legalMoves"][0]
        .as_str()
        .unwrap()
        .to_string();
    api.play(&id, &reply).await;
    let done = await_review(&api, &id).await;
    assert_eq!(done["history"].as_array().unwrap().len(), 4);
    assert_eq!(done["review"]["analysed"], 5);
    assert_eq!(engine.requests_on(Lane::Review).len(), 5);
}

// ---------------------------------------------------------------------- grading

#[tokio::test]
async fn a_move_that_throws_away_the_advantage_is_graded_from_both_positions_scores() {
    let (api, engine) = setup();
    let start = Position::start();
    let after_e4 = start.play("e2e4").unwrap().after.fen();
    let best_at_start = start.legal_moves().unwrap()[0].clone(); // the scripted engine's first choice
    assert_ne!(best_at_start, "e2e4");
    engine.script(&start.fen(), Score::centipawns(30)); // White is a little better
    engine.script(&after_e4, Score::centipawns(-490)); // after e4 White is losing

    let id = id_of(&api.create_play("WHITE", 5).await);
    api.play(&id, "e2e4").await;
    let first = await_review(&api, &id).await["history"][0].clone();

    assert_eq!(first["classification"], "Blunder");
    assert_eq!(first["centipawnLoss"], 520); // 30 - (-490)
    assert_eq!(
        first["bestMoveSan"].as_str().unwrap(),
        start.san(&best_at_start).unwrap()
    );
    assert_eq!(first["fen"].as_str().unwrap(), after_e4);
}

#[tokio::test]
async fn the_engines_first_choice_is_best_and_costs_nothing() {
    let (api, _engine) = setup();
    let best = Position::start().legal_moves().unwrap()[0].clone();
    let id = id_of(&api.create_sandbox(Some(START_FEN)).await);
    api.play(&id, &best).await;
    let entry = await_review(&api, &id).await["history"][0].clone();
    assert_eq!(entry["classification"], "Best");
    assert_eq!(entry["centipawnLoss"], 0);
}

#[tokio::test]
async fn every_position_carries_the_engines_best_move_and_line_for_the_client_to_show() {
    let (api, _engine) = setup();
    let id = id_of(&api.create_sandbox(Some(START_FEN)).await);
    let start = await_review(&api, &id).await["review"]["positions"][0].clone();
    let best = Position::start().legal_moves().unwrap()[0].clone();
    assert_eq!(start["bestMoveUci"].as_str().unwrap(), best);
    assert_eq!(
        start["bestMoveSan"].as_str().unwrap(),
        Position::start().san(&best).unwrap()
    );
    assert!(start["line"]["text"].as_str().unwrap().starts_with("1. "));
}

#[tokio::test]
async fn a_grade_from_a_deeper_manual_analysis_is_kept_over_the_reviews() {
    let (api, engine) = setup();
    let id = id_of(&api.create_play("WHITE", 5).await);
    api.play(&id, "e2e4").await;
    // The review saw no difference between the positions (every score is 0), so it grades e4 "Good".
    let reviewed = await_review(&api, &id).await;
    assert_eq!(reviewed["history"][0]["classification"], "Good");

    // A manual analysis that scores the positions differently grades the same move a Blunder.
    let after_e4 = Position::start().play("e2e4").unwrap().after.fen();
    engine.script(START_FEN, Score::centipawns(30));
    engine.script(&after_e4, Score::centipawns(-400));
    let manual = api
        .post(&format!("/api/v1/games/{id}/analysis"), r#"{"depth":12}"#)
        .await
        .expect(200);
    assert_eq!(manual["lastEvaluation"]["classification"], "Blunder");
    assert_eq!(manual["history"][0]["classification"], "Blunder");
    assert_eq!(
        await_review(&api, &id).await["history"][0]["classification"],
        "Blunder",
        "the manual grade wins over the review's"
    );
}

// ---------------------------------------------------------------------- what is not searched

#[tokio::test]
async fn a_finished_game_is_graded_through_its_last_move_and_the_mated_position_is_not_searched() {
    let (api, engine) = setup();
    let id = id_of(&api.create_sandbox(Some(START_FEN)).await);
    for uci in ["e2e4", "e7e5", "d1h5", "b8c6", "f1c4", "g8f6", "h5f7"] {
        api.play(&id, uci).await;
    }
    let game = await_review(&api, &id).await;
    assert_eq!(game["result"]["reason"], "CHECKMATE");

    let review = &game["review"];
    assert_eq!(review["positions"].as_array().unwrap().len(), 8);
    assert!(
        review["positions"][7].is_null(),
        "nothing to search after mate"
    );
    assert_eq!(review["analysed"], 8);
    assert_eq!(review["total"], 8);
    assert_eq!(engine.requests_on(Lane::Review).len(), 7);
    assert!(
        !game["history"][6]["classification"].is_null(),
        "the mating move is graded"
    );
}

#[tokio::test]
async fn an_illegal_sandbox_position_is_never_searched() {
    let (api, engine) = setup();
    let id = id_of(&api.create_sandbox(None).await); // an empty board has no kings
    let review = await_review(&api, &id).await["review"].clone();
    assert_eq!(review["total"], 0);
    assert_eq!(review["analysed"], 0);
    assert!(review["error"].is_null());
    assert!(engine.requests().is_empty());
}

// ---------------------------------------------------------------------- the game changes under the review

#[tokio::test]
async fn after_an_undo_the_review_covers_the_shorter_game_and_needs_no_new_searches() {
    let (api, engine) = setup();
    let id = id_of(&api.create_play("WHITE", 5).await);
    api.play(&id, "e2e4").await;
    await_review(&api, &id).await;
    let before = engine.requests_on(Lane::Review).len();

    api.post_empty(&format!("/api/v1/games/{id}/undo"))
        .await
        .expect(200);
    let game = await_review(&api, &id).await;
    assert!(game["history"].as_array().unwrap().is_empty());
    assert_eq!(game["review"]["positions"].as_array().unwrap().len(), 1);
    assert_eq!(game["review"]["analysed"], 1);
    assert_eq!(
        engine.requests_on(Lane::Review).len(),
        before,
        "the start position was already known"
    );
}

#[tokio::test]
async fn editing_a_sandbox_position_evaluates_the_new_position() {
    let (api, engine) = setup();
    let id = id_of(&api.create_sandbox(Some(START_FEN)).await);
    await_review(&api, &id).await;
    let before = engine.requests_on(Lane::Review).len();
    api.post(
        &format!("/api/v1/games/{id}/setup"),
        r#"{"pieces":[{"square":"e1","color":"WHITE","type":"k"},{"square":"e8","color":"BLACK","type":"k"},
                      {"square":"a2","color":"WHITE","type":"p"}],
            "sideToMove":"WHITE","castling":{},"enPassant":null}"#,
    )
    .await
    .expect(200);
    let game = await_review(&api, &id).await;
    assert!(!game["review"]["positions"][0]["line"].is_null());
    assert_eq!(engine.requests_on(Lane::Review).len(), before + 1);
}

#[tokio::test]
async fn a_review_that_cannot_run_says_why_and_the_next_change_tries_again() {
    let (api, engine) = setup();
    engine.set_down(true);
    let id = id_of(&api.create_sandbox(Some(START_FEN)).await);
    let failed = await_review(&api, &id).await["review"].clone();
    assert_eq!(failed["running"], false);
    assert!(
        failed["error"]
            .as_str()
            .unwrap()
            .contains("scripted engine is down"),
        "{failed}"
    );
    assert_eq!(failed["analysed"], 0);

    engine.set_down(false);
    api.play(&id, "e2e4").await; // a change starts a new pass
    let recovered = await_review(&api, &id).await["review"].clone();
    assert!(recovered["error"].is_null(), "{recovered}");
    assert_eq!(recovered["analysed"], 2);
}
