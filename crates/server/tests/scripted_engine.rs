//! Everything that depends on what the engine says, with a scripted engine so the answers are known in advance: the
//! PLAY loop, atomic commits, skill levels, undo, and move grading. Ported from the Java `ScriptedEngineApiTest`.

mod common;

use std::sync::Arc;

use chess_core::{Position, START_FEN, Score};
use common::{Api, ScriptedEngine, config, id_of};
use engine::{Lane, SearchLimit};
use serde_json::Value;

fn setup() -> (Api, Arc<ScriptedEngine>) {
    let engine = ScriptedEngine::new();
    let mut config = config();
    config.engine.sandbox_depth = 9;
    config.engine.play_move_time_ms = 123;
    (Api::new(engine.clone(), &config), engine)
}

fn moves_path(id: &str) -> String {
    format!("/api/v1/games/{id}/moves")
}

fn analysis_path(id: &str) -> String {
    format!("/api/v1/games/{id}/analysis")
}

#[tokio::test]
async fn after_the_human_move_stockfish_replies_at_the_chosen_skill() {
    let (api, engine) = setup();
    let id = id_of(&api.create_play("WHITE", 4).await);
    let after = api.play(&id, "e2e4").await;

    let history = after["history"].as_array().unwrap();
    assert_eq!(history.len(), 2);
    assert_eq!(history[0]["san"], "e4");
    let reply = history[1]["uci"].as_str().unwrap();
    let after_e4 = Position::start().play("e2e4").unwrap().after;
    assert!(after_e4.legal_moves().unwrap().contains(&reply.to_string()));
    assert_eq!(
        history[1]["san"].as_str().unwrap(),
        after_e4.san(reply).unwrap()
    );
    assert_eq!(
        after["fen"].as_str().unwrap(),
        after_e4.play(reply).unwrap().after.fen()
    );
    assert_eq!(after["turn"], "WHITE");
    assert_eq!(after["check"], false);

    let request = &engine.requests()[0];
    assert_eq!(request.skill_level, 4);
    assert_eq!(request.multi_pv, 1);
    assert_eq!(request.limit, SearchLimit::MoveTimeMillis(123));
    assert_eq!(
        request.position.command().unwrap(),
        "position startpos moves e2e4"
    );
}

#[tokio::test]
async fn a_skill_level_change_applies_to_later_engine_moves() {
    let (api, engine) = setup();
    let id = id_of(&api.create_play("WHITE", 2).await);
    api.play(&id, "e2e4").await;
    let changed = api
        .post(&moves_path(&id), r#"{"uci":"d2d4","skillLevel":17}"#)
        .await
        .expect(200);
    assert_eq!(changed["skillLevel"], 17);
    api.play(&id, "g1f3").await;

    let skills: Vec<u8> = engine.requests().iter().map(|r| r.skill_level).collect();
    assert_eq!(skills, [2, 17, 17]);
    assert_eq!(api.get_game(&id).await["skillLevel"], 17);
}

#[tokio::test]
async fn an_out_of_range_skill_on_a_move_is_400_and_nothing_moves() {
    let (api, _engine) = setup();
    let id = id_of(&api.create_play("WHITE", 2).await);
    api.post(&moves_path(&id), r#"{"uci":"e2e4","skillLevel":99}"#)
        .await
        .expect(400);
    assert!(
        api.get_game(&id).await["history"]
            .as_array()
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn playing_black_lets_the_engine_open() {
    let (api, _engine) = setup();
    let game = api.create_play("BLACK", 6).await;
    assert_eq!(game["history"].as_array().unwrap().len(), 1);
    assert_eq!(game["turn"], "BLACK");
    assert_eq!(game["humanColor"], "BLACK");
    // White is the engine, so a Black move works and White answers again.
    let after = api.play(&id_of(&game), "e7e5").await;
    assert_eq!(after["history"].as_array().unwrap().len(), 3);
    assert_eq!(after["turn"], "BLACK");
}

#[tokio::test]
async fn you_cannot_move_for_the_engine() {
    let (api, _engine) = setup();
    let id = id_of(&api.create_play("BLACK", 6).await);
    // It is Black's turn (yours). A White move is simply not legal for the side to move.
    api.post(&moves_path(&id), r#"{"uci":"e2e4"}"#)
        .await
        .expect(400);
}

#[tokio::test]
async fn if_the_engine_fails_mid_move_neither_move_is_kept() {
    let (api, engine) = setup();
    let id = id_of(&api.create_play("WHITE", 3).await);
    let before = api.get_game(&id).await["fen"].clone();
    engine.set_down(true);
    api.post(&moves_path(&id), r#"{"uci":"e2e4"}"#)
        .await
        .expect(503);
    let game = api.get_game(&id).await;
    assert_eq!(game["fen"], before);
    assert!(game["history"].as_array().unwrap().is_empty());

    engine.set_down(false);
    api.play(&id, "e2e4").await;
}

#[tokio::test]
async fn when_the_human_mates_the_engine_does_not_reply() {
    let (api, engine) = setup();
    let game = api
        .create(r#"{"mode":"PLAY","humanColor":"WHITE","skillLevel":1,"fen":"6k1/5ppp/8/8/8/8/8/R5K1 w - - 0 1"}"#)
        .await;
    let after = api.play(&id_of(&game), "a1a8").await;
    assert_eq!(after["history"].as_array().unwrap().len(), 1);
    assert_eq!(after["result"]["outcome"], "WHITE_WIN");
    assert_eq!(after["result"]["reason"], "CHECKMATE");
    assert!(engine.requests().is_empty());
}

#[tokio::test]
async fn moves_run_on_the_play_lane_and_analysis_on_the_analysis_lane() {
    // A player is waiting on a move, so moves must never share a queue with a deep analysis.
    let (api, engine) = setup();
    let play = id_of(&api.create_play("WHITE", 5).await);
    api.play(&play, "e2e4").await;
    let sandbox = id_of(&api.create_sandbox(Some(START_FEN)).await);
    api.post_empty(&format!("/api/v1/games/{sandbox}/engine-move"))
        .await
        .expect(200);
    let requests = engine.requests();
    assert_eq!(requests.len(), 2);
    assert!(requests.iter().all(|r| r.lane == Lane::Play));

    engine.clear_requests();
    api.post(&analysis_path(&play), r#"{"depth":10}"#)
        .await
        .expect(200);
    let requests = engine.requests();
    assert!(!requests.is_empty());
    assert!(requests.iter().all(|r| r.lane == Lane::Analysis));
}

#[tokio::test]
async fn sandbox_engine_move_plays_at_skill_20_to_a_fixed_depth_and_returns_the_same_payload() {
    let (api, engine) = setup();
    let id = id_of(&api.create_sandbox(Some(START_FEN)).await);
    let path = format!("/api/v1/games/{id}/engine-move");
    let after = api.post_empty(&path).await.expect(200);
    assert_eq!(after["history"].as_array().unwrap().len(), 1);
    assert_eq!(after["turn"], "BLACK");
    for key in ["legalMoves", "lines", "check", "result"] {
        assert!(after.get(key).is_some(), "missing {key}");
    }
    let request = &engine.requests()[0];
    assert_eq!(request.skill_level, 20);
    assert_eq!(request.limit, SearchLimit::Depth(9));
    // and again for Black: Stockfish does not move by itself, only when asked
    assert_eq!(engine.requests().len(), 1);
    api.post_empty(&path).await.expect(200);
    assert_eq!(
        api.get_game(&id).await["history"].as_array().unwrap().len(),
        2
    );
}

#[tokio::test]
async fn sandbox_moves_never_trigger_the_engine() {
    let (api, engine) = setup();
    let id = id_of(&api.create_sandbox(Some(START_FEN)).await);
    api.play(&id, "e2e4").await;
    assert!(engine.requests().is_empty());
}

#[tokio::test]
async fn undo_in_play_takes_back_both_moves() {
    let (api, _engine) = setup();
    let id = id_of(&api.create_play("WHITE", 3).await);
    let start = api.get_game(&id).await["fen"].clone();
    let undo = format!("/api/v1/games/{id}/undo");
    api.post_empty(&undo).await.expect(409);
    api.play(&id, "e2e4").await;
    api.play(&id, "d2d4").await;
    let one = api.post_empty(&undo).await.expect(200);
    assert_eq!(one["history"].as_array().unwrap().len(), 2);
    assert_eq!(one["turn"], "WHITE");
    let two = api.post_empty(&undo).await.expect(200);
    assert!(two["history"].as_array().unwrap().is_empty());
    assert_eq!(two["fen"], start);
}

#[tokio::test]
async fn undo_when_playing_black_never_leaves_the_engine_on_the_move() {
    let (api, _engine) = setup();
    let id = id_of(&api.create_play("BLACK", 3).await);
    let undo = format!("/api/v1/games/{id}/undo");
    api.post_empty(&undo).await.expect(409); // only the engine's opening
    api.play(&id, "e7e5").await;
    let undone = api.post_empty(&undo).await.expect(200);
    assert_eq!(undone["history"].as_array().unwrap().len(), 1);
    assert_eq!(undone["turn"], "BLACK");
}

// ---------------------------------------------------------------------- analysis and grading

#[tokio::test]
async fn analysis_returns_lines_in_san_from_whites_point_of_view_and_does_not_change_the_position()
{
    let (api, engine) = setup();
    engine.script(START_FEN, Score::centipawns(31));
    let id = id_of(&api.create_sandbox(Some(START_FEN)).await);
    let result = api
        .post(&analysis_path(&id), r#"{"depth":12,"multipv":3}"#)
        .await
        .expect(200);

    assert_eq!(result["fen"], START_FEN);
    assert!(result["history"].as_array().unwrap().is_empty());
    let lines = result["lines"].as_array().unwrap();
    assert_eq!(lines.len(), 3);
    assert_eq!(lines[0]["multipv"], 1);
    assert_eq!(lines[0]["cp"], 31);
    assert!(lines[0]["mate"].is_null());
    assert!(!lines[0]["san"].as_array().unwrap().is_empty());
    assert!(result["lastEvaluation"].is_null());
    let request = &engine.requests()[0];
    assert_eq!(request.limit, SearchLimit::Depth(12));
    assert_eq!(request.multi_pv, 3);
    assert_eq!(request.skill_level, 20);

    // lines belong to this position: any change to it clears them
    let moved = api.play(&id, "e2e4").await;
    assert!(moved["lines"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn defaults_are_depth_18_and_one_line() {
    let (api, engine) = setup();
    let id = id_of(&api.create_sandbox(Some(START_FEN)).await);
    api.post_empty(&analysis_path(&id)).await.expect(200);
    api.post(&analysis_path(&id), "{}").await.expect(200);
    let requests = engine.requests();
    assert_eq!(requests.len(), 2);
    for request in requests {
        assert_eq!(request.limit, SearchLimit::Depth(18));
        assert_eq!(request.multi_pv, 1);
    }
}

#[tokio::test]
async fn a_mate_score_is_reported_as_mate_in_n() {
    let (api, engine) = setup();
    let fen = "6k1/5ppp/8/8/8/8/8/R5K1 w - - 0 1";
    engine.script(fen, Score::mate_in(1));
    let id = id_of(&api.create_sandbox(Some(fen)).await);
    let result = api.post(&analysis_path(&id), "{}").await.expect(200);
    assert_eq!(result["lines"][0]["mate"], 1);
    assert!(result["lines"][0]["cp"].is_null());
}

#[tokio::test]
async fn the_last_human_move_is_graded_against_the_engines_best_at_the_same_depth() {
    let (api, engine) = setup();
    let id = id_of(&api.create_play("WHITE", 3).await);
    let after_h4 = Position::start().play("h2h4").unwrap().after.fen();
    engine.script(START_FEN, Score::centipawns(30)); // before the move: White is slightly better
    engine.script(&after_h4, Score::centipawns(-400)); // after it: White is clearly worse

    api.play(&id, "h2h4").await;
    engine.clear_requests();
    let result = api
        .post(&analysis_path(&id), r#"{"depth":14}"#)
        .await
        .expect(200);

    let eval = &result["lastEvaluation"];
    assert_eq!(eval["perspective"], "WHITE");
    assert_eq!(eval["moveUci"], "h2h4");
    assert_eq!(eval["moveSan"], "h4");
    assert_eq!(eval["before"]["cp"], 30);
    assert_eq!(eval["after"]["cp"], -400);
    assert_eq!(eval["centipawnLoss"], 430);
    assert_eq!(eval["classification"], "Blunder");
    assert_eq!(eval["bestMoveUci"], "a2a3"); // the scripted engine's first choice
    assert_eq!(eval["depth"], 14);
    // the label sticks to the move in the history, and the engine reply stays unlabelled
    assert_eq!(result["history"][0]["classification"], "Blunder");
    assert!(result["history"][1]["classification"].is_null());
    // current position was also analysed
    assert_eq!(result["lines"].as_array().unwrap().len(), 1);
    assert!(
        engine
            .requests()
            .iter()
            .all(|r| r.limit == SearchLimit::Depth(14))
    );
}

#[tokio::test]
async fn the_engines_first_choice_is_labelled_best() {
    let (api, engine) = setup();
    let id = id_of(&api.create_play("WHITE", 3).await);
    api.play(&id, "a2a3").await;
    // even if the search at "after" disagrees wildly, the engine's first move is Best
    engine.script(
        &Position::start().play("a2a3").unwrap().after.fen(),
        Score::centipawns(-900),
    );
    let result = api.post(&analysis_path(&id), "{}").await.expect(200);
    assert_eq!(result["lastEvaluation"]["classification"], "Best");
    assert_eq!(result["lastEvaluation"]["centipawnLoss"], 0);
    assert_eq!(result["history"][0]["classification"], "Best");
}

#[tokio::test]
async fn throwing_away_a_forced_mate_is_a_blunder_even_if_the_centipawn_score_stays_high() {
    let (api, engine) = setup();
    let fen = "6k1/5ppp/8/8/8/8/8/R5K1 w - - 0 1";
    let id = id_of(&api.create_sandbox(Some(fen)).await);
    engine.script(fen, Score::mate_in(1));
    let after_king = Position::from_fen(fen)
        .unwrap()
        .play("g1h1")
        .unwrap()
        .after
        .fen();
    engine.script(&after_king, Score::centipawns(900));
    api.play(&id, "g1h1").await;
    let result = api.post(&analysis_path(&id), "{}").await.expect(200);
    let eval = &result["lastEvaluation"];
    assert_eq!(eval["before"]["mate"], 1);
    assert_eq!(eval["after"]["cp"], 900);
    assert_eq!(eval["classification"], "Blunder");
}

#[tokio::test]
async fn black_moves_are_graded_from_blacks_point_of_view() {
    let (api, engine) = setup();
    let id = id_of(&api.create_sandbox(Some(START_FEN)).await);
    api.play(&id, "e2e4").await;
    let after_e4 = Position::start().play("e2e4").unwrap().after;
    let after_e5 = after_e4.play("e7e5").unwrap().after.fen();
    engine.script(&after_e4.fen(), Score::centipawns(40)); // White +0.40 => Black -40
    engine.script(&after_e5, Score::centipawns(260)); // White +2.60 => Black -260: lost 220
    api.play(&id, "e7e5").await;
    let eval = api.post(&analysis_path(&id), "{}").await.expect(200)["lastEvaluation"].clone();
    assert_eq!(eval["perspective"], "BLACK");
    assert_eq!(eval["before"]["cp"], -40);
    assert_eq!(eval["after"]["cp"], -260);
    assert_eq!(eval["centipawnLoss"], 220);
    assert_eq!(eval["classification"], "Blunder");
}

#[tokio::test]
async fn a_move_that_ends_the_game_by_checkmate_is_graded_without_another_search() {
    let (api, engine) = setup();
    let id = id_of(
        &api.create_sandbox(Some("6k1/5ppp/8/8/8/8/8/R5K1 w - - 0 1"))
            .await,
    );
    api.play(&id, "a1a8").await;
    let result = api.post(&analysis_path(&id), "{}").await.expect(200);
    assert!(result["lines"].as_array().unwrap().is_empty());
    assert_eq!(result["result"]["outcome"], "WHITE_WIN");
    assert_eq!(result["lastEvaluation"]["after"]["mate"], 0);
    // The scripted engine's first choice is not a1a8, so the label is not Best. Mate now loses nothing: Good, loss 0.
    assert_eq!(result["lastEvaluation"]["centipawnLoss"], 0);
    assert_eq!(result["lastEvaluation"]["classification"], "Good");
    assert_eq!(engine.requests().len(), 1, "only the \"before\" search ran");
}

#[tokio::test]
async fn analysis_with_the_engine_down_is_503_and_stores_nothing() {
    let (api, engine) = setup();
    let id = id_of(&api.create_sandbox(Some(START_FEN)).await);
    engine.set_down(true);
    let error = api.post_empty(&analysis_path(&id)).await.expect(503);
    assert_eq!(error["status"], 503);
    assert!(
        api.get_game(&id).await["lines"]
            .as_array()
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn health_shows_the_scripted_engine_up() {
    let (api, _engine) = setup();
    let health = api.get("/api/v1/health").await.expect(200);
    assert_eq!(health["status"], "UP");
    assert_eq!(health["engine"]["status"], "UP");
    assert_eq!(health["engine"]["name"], "ScriptedFish");
}

#[tokio::test]
async fn a_busy_engine_is_503_with_retry_after_and_leaves_the_game_unchanged() {
    let (api, engine) = setup();
    let id = id_of(&api.create_play("WHITE", 5).await);
    engine.set_busy(true);
    let reply = api.post(&moves_path(&id), r#"{"uci":"e2e4"}"#).await;
    assert_eq!(reply.header("retry-after"), "5");
    let error = reply.expect(503);
    assert_eq!(
        error["message"],
        "Stockfish is busy with other searches. Try again in a few seconds."
    );
    // the human's e2e4 was not kept: the move and the reply are one unit
    let game: Value = api.get_game(&id).await;
    assert!(game["history"].as_array().unwrap().is_empty());

    let sandbox = id_of(&api.create_sandbox(Some(START_FEN)).await);
    let reply = api.post(&analysis_path(&sandbox), "{}").await;
    assert_eq!(reply.header("retry-after"), "5");
    reply.expect(503);
}
