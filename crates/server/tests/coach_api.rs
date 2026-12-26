//! The coach through its API, with the real engine adapter over the scripted engine: a finished game is found, analysed by the
//! worker, and then shown to the people who played it, and only to them.

mod common;

use std::sync::Arc;

use chess_core::{Position, Score};
use chess_server::auth::Auth;
use chess_server::coach::{CoachStore, RunOutcome, Worker};
use chess_server::coach_engine::EngineEvals;
use chess_server::config::AuthMode;
use chess_server::startup::worker_config;
use chess_server::store::*;
use chess_server::{AppState, Config, router};
use chrono::{Duration, Utc};
use common::{Api, ScriptedEngine, config};
use engine::Lane;

const GAME: [&str; 10] = [
    "e2e4", "e7e5", "g1f3", "b8c6", "f1c4", "g8f6", "d2d3", "d7d6", "c2c3", "f8e7",
];

fn match_record(id: &str, moves: &[&str]) -> MatchRecord {
    let finished = Utc::now().naive_utc() - Duration::hours(2);
    MatchRecord {
        id: id.into(),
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
        start_fen: Position::start().fen(),
        moves: moves
            .iter()
            .map(|m| MoveRec {
                uci: m.to_string(),
                san: String::new(),
                class: None,
                think_ms: Some(1500),
            })
            .collect(),
        result: Some(ResultRec {
            outcome: "DRAW".into(),
            reason: "AGREEMENT".into(),
        }),
        white_ms: 0,
        black_ms: 0,
        running: None,
        draw_offer: None,
        seq: 1,
        created_at: finished - Duration::hours(1),
        updated_at: finished,
        finished_at: Some(finished),
    }
}

struct World {
    api: Api,
    store: Arc<MemoryStore>,
    engine: Arc<ScriptedEngine>,
    worker: Worker,
}

fn world(with_coach: bool, tweak: impl FnOnce(&mut Config)) -> World {
    let mut config = config();
    config.auth = Some(AuthMode::Dev);
    tweak(&mut config);
    let store = Arc::new(MemoryStore::new());
    let engine = ScriptedEngine::new();
    let mut state = AppState::with_store(
        &config,
        engine.clone(),
        Auth::for_mode(AuthMode::Dev, None),
        store.clone(),
        Arc::new(StoreStatus::new("TEST")),
    );
    if with_coach {
        state = state.with_coach(store.clone());
    }
    let worker = Worker::new(
        "test-worker",
        store.clone() as Arc<dyn CoachStore>,
        Arc::new(EngineEvals::new(engine.clone(), "scripted")),
        worker_config(&config),
    );
    World {
        api: Api::from_router(router(state, &config)),
        store,
        engine,
        worker,
    }
}

impl World {
    /// Looks for games and works until the queue is empty. Returns how many were analysed.
    async fn work(&self) -> usize {
        self.worker.discover().await.unwrap();
        let mut done = 0;
        for _ in 0..50 {
            match self.worker.run_one().await.unwrap() {
                RunOutcome::Idle => break,
                RunOutcome::Analysed { .. } => done += 1,
                other => panic!("unexpected: {other:?}"),
            }
        }
        done
    }
}

#[tokio::test]
async fn a_finished_game_is_analysed_and_shown_only_to_those_who_played_it() {
    let w = world(true, |_| {});
    w.store
        .save_match(&match_record("m1", &GAME))
        .await
        .unwrap();
    // Before the worker has been: nothing analysed, one waiting.
    let before = w
        .api
        .get_as("dev-alice", "/api/v1/coach/status")
        .await
        .expect(200);
    assert_eq!(before["enabled"], true);
    assert_eq!(
        (before["analysed"].as_u64(), before["waiting"].as_u64()),
        (Some(0), Some(1))
    );
    w.api
        .get_as("dev-alice", "/api/v1/coach/games/match/m1")
        .await
        .expect(404);

    assert_eq!(w.work().await, 1);

    let after = w
        .api
        .get_as("dev-alice", "/api/v1/coach/status")
        .await
        .expect(200);
    assert_eq!(
        (after["analysed"].as_u64(), after["waiting"].as_u64()),
        (Some(1), Some(0))
    );
    assert!(after["lastAnalysedAt"].is_string());
    assert_eq!(
        w.api
            .get_as("dev-bob", "/api/v1/coach/status")
            .await
            .expect(200)["analysed"],
        1
    );
    assert_eq!(
        w.api
            .get_as("dev-carol", "/api/v1/coach/status")
            .await
            .expect(200)["analysed"],
        0
    );

    let game = w
        .api
        .get_as("dev-alice", "/api/v1/coach/games/match/m1")
        .await
        .expect(200);
    assert_eq!(game["status"], "DONE");
    assert_eq!(game["yourSide"], "white");
    assert_eq!(game["plies"], 10);
    assert_eq!(game["engine"], "scripted");
    assert_eq!(
        game["evals"].as_array().unwrap().len(),
        11,
        "one per position, the start included"
    );
    assert_eq!(game["summary"]["white"]["moves"], 5);
    assert_eq!(game["summary"]["black"]["moves"], 5);
    assert_eq!(game["summary"]["white"]["timedMoves"], 5);
    assert_eq!(
        w.api
            .get_as("dev-bob", "/api/v1/coach/games/MATCH/m1")
            .await
            .expect(200)["yourSide"],
        "black",
        "the kind is not case sensitive"
    );

    // Not yours, no such game, no such kind: all the same answer, so nothing is given away.
    w.api
        .get_as("dev-carol", "/api/v1/coach/games/match/m1")
        .await
        .expect(404);
    w.api
        .get_as("dev-alice", "/api/v1/coach/games/match/nope")
        .await
        .expect(404);
    w.api
        .get_as("dev-alice", "/api/v1/coach/games/chess960/m1")
        .await
        .expect(404);
    w.api.get("/api/v1/coach/status").await.expect(401);
}

#[tokio::test]
async fn the_worker_asks_the_engine_one_line_per_position_on_the_review_lane() {
    let w = world(true, |c| c.coach.depth = 9);
    w.engine.script(
        &Position::start().play_all(&GAME[..1]).unwrap().fen(),
        Score::centipawns(35),
    );
    w.store
        .save_match(&match_record("m2", &GAME))
        .await
        .unwrap();
    assert_eq!(w.work().await, 1);
    let asked = w.engine.requests();
    assert_eq!(
        asked.len(),
        11,
        "ten moves make eleven positions, and each is searched once"
    );
    assert!(
        asked
            .iter()
            .all(|r| matches!(r.limit, engine::SearchLimit::Depth(9))),
        "the configured depth"
    );
    assert!(asked.iter().all(|r| r.lane == Lane::Review));
    assert!(asked.iter().all(|r| r.multi_pv == 1));
    assert!(
        w.engine.requests_on(Lane::Play).is_empty(),
        "players' engines are left alone"
    );
}

#[tokio::test]
async fn without_the_database_or_with_the_coach_off_the_api_says_so() {
    let w = world(false, |_| {});
    let status = w
        .api
        .get_as("dev-alice", "/api/v1/coach/status")
        .await
        .expect(200);
    assert_eq!(status["enabled"], false);
    assert!(status["reason"].as_str().unwrap().contains("database"));
    w.api
        .get_as("dev-alice", "/api/v1/coach/games/match/m1")
        .await
        .expect(404);

    let off = world(true, |c| c.coach.enabled = false);
    let status = off
        .api
        .get_as("dev-alice", "/api/v1/coach/status")
        .await
        .expect(200);
    assert_eq!(status["enabled"], false);
    assert!(
        status["reason"]
            .as_str()
            .unwrap()
            .contains("CHESS_COACH_ENABLED")
    );
}

#[tokio::test]
async fn with_sign_in_off_there_is_nobody_to_follow() {
    let mut config = config();
    config.auth = Some(AuthMode::Off);
    let store = Arc::new(MemoryStore::new());
    let state = AppState::with_store(
        &config,
        ScriptedEngine::new(),
        Auth::for_mode(AuthMode::Off, None),
        store.clone(),
        Arc::new(StoreStatus::new("TEST")),
    )
    .with_coach(store);
    let api = Api::from_router(router(state, &config));
    api.get("/api/v1/coach/status").await.expect(409);
}

const FOOL: [&str; 4] = ["f2f3", "e7e5", "g2g4", "d8h4"];

#[tokio::test]
async fn the_findings_of_a_game_are_your_own_moves_with_the_position_and_the_reason() {
    let w = world(true, |c| c.coach.min_plies = 4);
    // Whatever the scripted engine's first choice is, the position after 2.g4 is lost to a mate in one.
    w.engine.script(
        &Position::start().play_all(&FOOL[..3]).unwrap().fen(),
        Score::mate_in(-1),
    );
    w.store
        .save_match(&match_record("fool", &FOOL))
        .await
        .unwrap();
    w.api
        .get_as("dev-alice", "/api/v1/coach/games/match/fool/findings")
        .await
        .expect(404);

    assert_eq!(w.work().await, 1);

    let mine = w
        .api
        .get_as("dev-alice", "/api/v1/coach/games/match/fool/findings")
        .await
        .expect(200);
    assert_eq!(mine["yourSide"], "white");
    let list = mine["findings"].as_array().unwrap();
    let blunder = list
        .iter()
        .find(|f| f["ply"] == 3)
        .expect("2.g4 is a finding");
    assert_eq!(
        (blunder["san"].as_str(), blunder["grade"].as_str()),
        (Some("g4"), Some("Blunder"))
    );
    assert_eq!(
        blunder["fen"],
        Position::start().play_all(&FOOL[..2]).unwrap().fen(),
        "the position before the move"
    );
    let tag = blunder["tags"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["motif"] == "mate")
        .expect("a mate tag");
    assert_eq!(tag["role"], "ALLOWED");
    assert!(tag["score"].as_u64().unwrap() >= 50);
    assert!(
        tag["basis"][0].as_str().unwrap().contains("mate in 1"),
        "{tag}"
    );
    assert!(
        list.iter().all(|f| f["subject"] == "alice"),
        "only your own moves"
    );

    // Bob's only move that mattered was the mate itself.
    let his = w
        .api
        .get_as("dev-bob", "/api/v1/coach/games/match/fool/findings")
        .await
        .expect(200);
    assert!(his["findings"].as_array().unwrap().is_empty(), "{his}");
    w.api
        .get_as("dev-carol", "/api/v1/coach/games/match/fool/findings")
        .await
        .expect(404);
    w.api
        .get_as("dev-alice", "/api/v1/coach/games/chess960/fool/findings")
        .await
        .expect(404);
    w.api
        .get("/api/v1/coach/games/match/fool/findings")
        .await
        .expect(401);
}

#[tokio::test]
async fn the_lesson_of_a_game_shows_where_it_turned_and_lets_a_better_move_be_tried() {
    let w = world(true, |c| c.coach.min_plies = 4);
    w.engine.script(
        &Position::start().play_all(&FOOL[..3]).unwrap().fen(),
        Score::mate_in(-1),
    );
    w.store
        .save_match(&match_record("fool", &FOOL))
        .await
        .unwrap();
    let none = w
        .api
        .get_as("dev-alice", "/api/v1/coach/lessons")
        .await
        .expect(200);
    assert_eq!(none["games"], serde_json::json!([]));
    assert_eq!(w.work().await, 1);

    let listed = w
        .api
        .get_as("dev-alice", "/api/v1/coach/lessons")
        .await
        .expect(200);
    let game = &listed["games"][0];
    assert_eq!(
        (game["kind"].as_str(), game["id"].as_str()),
        (Some("MATCH"), Some("fool"))
    );
    assert_eq!(game["yourSide"], "white");
    assert_eq!(game["against"], "HUMAN");
    assert!(game["blunders"].as_u64().unwrap() >= 1, "{game}");
    assert_eq!(
        game["turningPoint"],
        serde_json::json!({ "ply": 3, "san": "g4" })
    );

    let lesson = w
        .api
        .get_as("dev-alice", "/api/v1/coach/games/match/fool/lesson")
        .await
        .expect(200);
    assert_eq!(lesson["turningPly"], 3);
    let moment = lesson["moments"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["ply"] == 3)
        .expect("2.g4 is a moment");
    let before = Position::start().play_all(&FOOL[..2]).unwrap();
    assert_eq!(moment["moveNumber"], 2);
    assert_eq!(moment["fen"], before.fen());
    assert_eq!(
        moment["fenAfter"],
        Position::start().play_all(&FOOL[..3]).unwrap().fen()
    );
    let best = moment["bestUci"].as_str().expect("a better move");
    assert_eq!(
        moment["bestFenAfter"],
        before.play(best).unwrap().after.fen()
    );
    assert!(
        moment["legalMoves"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m == best)
    );
    assert_ne!(moment["standingBefore"], "LOSING");
    assert_eq!(moment["standingAfter"], "LOSING");
    assert!(
        moment["tags"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["motif"] == "mate")
    );

    // Bob played it too: it is in his list, but nothing of his turned it. Carol did not, so she sees neither.
    let his = w
        .api
        .get_as("dev-bob", "/api/v1/coach/lessons")
        .await
        .expect(200);
    assert_eq!(his["games"][0]["turningPoint"], serde_json::Value::Null);
    let hers = w
        .api
        .get_as("dev-carol", "/api/v1/coach/lessons")
        .await
        .expect(200);
    assert_eq!(hers["games"], serde_json::json!([]));
    w.api
        .get_as("dev-carol", "/api/v1/coach/games/match/fool/lesson")
        .await
        .expect(404);
    w.api.get("/api/v1/coach/lessons").await.expect(401);
}

#[tokio::test]
async fn a_game_analysed_before_the_classifier_existed_is_classified_from_its_stored_evaluations() {
    use chess_server::coach::ports::DONE;
    use chess_server::coach::{AnalysisRecord, PlyEval};
    let w = world(true, |c| c.coach.min_plies = 4);
    let record = match_record("old", &FOOL);
    w.store.save_match(&record).await.unwrap();
    let ev = |value: i32| PlyEval {
        value,
        best: None,
        depth: 12,
    };
    w.store
        .save_analysis(&AnalysisRecord {
            source_kind: "MATCH".into(),
            source_id: "old".into(),
            version: chess_server::coach::ANALYSIS_VERSION,
            status: DONE.into(),
            reason: None,
            depth: 12,
            engine: "earlier".into(),
            plies: 4,
            white: Some("alice".into()),
            black: Some("bob".into()),
            played_at: record.updated_at,
            evals: vec![ev(0), ev(0), ev(0), ev(-99_999), ev(-100_000)],
            summary: None,
            analysed_at: record.updated_at,
        })
        .await
        .unwrap();
    w.api
        .get_as("dev-alice", "/api/v1/coach/games/match/old/findings")
        .await
        .expect(404);

    assert_eq!(w.worker.classify_pending().await.unwrap(), 1);
    assert_eq!(
        w.worker.classify_pending().await.unwrap(),
        0,
        "once is enough"
    );

    let mine = w
        .api
        .get_as("dev-alice", "/api/v1/coach/games/match/old/findings")
        .await
        .expect(200);
    assert_eq!(mine["findings"][0]["ply"], 3);
    assert_eq!(
        mine["features"]["queenMovesFirst10"], 0,
        "the opening features are kept too"
    );
}

#[tokio::test]
async fn the_categories_are_written_out() {
    let w = world(true, |_| {});
    let c = w
        .api
        .get_as("dev-alice", "/api/v1/coach/categories")
        .await
        .expect(200);
    let motifs = c["motifs"].as_array().unwrap();
    assert_eq!(motifs.len(), 7);
    assert!(
        motifs
            .iter()
            .all(|m| !m["definition"].as_str().unwrap().is_empty())
    );
    assert!(
        c["scoreMeans"]
            .as_str()
            .unwrap()
            .contains("not a probability")
    );
    w.api.get("/api/v1/coach/categories").await.expect(401);
}

/// A game the worker never saw, classified by hand: `fails` of `chances` fork chances failed, in a game `days` days ago.
fn seeded(id: usize, days: i64, chances: u32, fails: u32) -> chess_server::coach::Classification {
    use chess_server::coach::counters::{Category, Counter};
    use chess_server::coach::motifs::Motif;
    use chess_server::coach::ports::Opponent;
    use chess_server::coach::summary::Phase;
    use chess_server::coach::{
        ANALYSIS_VERSION, CLASSIFIER_VERSION, Classification, Finding, Role, Tag,
    };
    let at = Utc::now().naive_utc() - Duration::days(days);
    let finding = |ply: u32| Finding {
        ply,
        subject: "alice".into(),
        side: "WHITE".into(),
        uci: "g2g4".into(),
        san: "g4".into(),
        best_uci: Some("c3d5".into()),
        best_san: Some("Nd5+".into()),
        phase: "MIDDLEGAME".into(),
        grade: "Mistake".into(),
        cp_loss: 250 + ply as i32,
        win_loss: 20.0,
        eval_before: 100,
        eval_after: -150,
        tags: vec![Tag {
            motif: Motif::Fork,
            role: Role::Missed,
            score: 80,
            shown_by: "Nd5+".into(),
            squares: vec!["d5".into()],
            basis: vec!["the knight attacks the king and the queen".into()],
        }],
    };
    Classification {
        source_kind: "MATCH".into(),
        source_id: format!("seed{id}"),
        version: ANALYSIS_VERSION,
        classifier: CLASSIFIER_VERSION,
        played_at: at,
        classified_at: at,
        features: None,
        opponent: Opponent::Human,
        styles: vec![],
        findings: (0..fails).map(|n| finding(10 + n * 2)).collect(),
        counters: vec![Counter {
            subject: "alice".into(),
            category: Category::Missed(Motif::Fork),
            opponent: Opponent::Human,
            phase: Phase::Middlegame,
            opportunities: chances,
            failures: fails,
            loss_sum: f64::from(fails) * 20.0,
        }],
    }
}

#[tokio::test]
async fn a_player_who_keeps_missing_forks_is_told_so_with_the_numbers_and_examples() {
    let w = world(true, |_| {});
    for n in 0..30 {
        w.store
            .save_classification(&seeded(n, 1 + (n as i64 % 25), 3, 2))
            .await
            .unwrap();
    }
    let list = w
        .api
        .get_as("dev-alice", "/api/v1/coach/weaknesses")
        .await
        .expect(200);
    assert_eq!(list["enabled"], true);
    let found = list["weaknesses"].as_array().unwrap();
    assert_eq!(found.len(), 1, "{list}");
    let fork = &found[0];
    assert_eq!(fork["category"], "MISSED_FORK");
    assert_eq!(fork["opponent"], "HUMAN");
    assert_eq!(
        (
            fork["opportunities"].as_u64(),
            fork["failures"].as_u64(),
            fork["games"].as_u64()
        ),
        (Some(90), Some(60), Some(30))
    );
    // All games are from the last month and nothing is earlier, so the coach cannot say which way it is going.
    assert_eq!(fork["state"], "NO_TREND");
    assert_eq!(
        fork["reference"]["provisional"], true,
        "no other people yet"
    );
    assert!(
        fork["interval"]["low"].as_f64().unwrap() > fork["reference"]["rate"].as_f64().unwrap()
    );
    assert!(fork["impact"].as_f64().unwrap() > 0.0);
    assert!(list["method"]["minimumOpportunities"].as_u64() == Some(20));

    // The whole table, every state.
    let all = w
        .api
        .get_as("dev-alice", "/api/v1/coach/weaknesses?state=all")
        .await
        .expect(200);
    assert!(!all["weaknesses"].as_array().unwrap().is_empty());
    // Only one kind of opponent.
    let bots = w
        .api
        .get_as(
            "dev-alice",
            "/api/v1/coach/weaknesses?state=all&opponent=BOT_EASY",
        )
        .await
        .expect(200);
    assert!(bots["weaknesses"].as_array().unwrap().is_empty());

    // One category, with the costliest moves as examples.
    let one = w
        .api
        .get_as("dev-alice", "/api/v1/coach/weaknesses/MISSED_FORK")
        .await
        .expect(200);
    let human = &one["byOpponent"][0];
    let examples = human["examples"].as_array().unwrap();
    assert_eq!(examples.len(), 5);
    assert_eq!(examples[0]["bestSan"], "Nd5+");
    assert!(
        examples[0]["cpLoss"].as_i64() >= examples[4]["cpLoss"].as_i64(),
        "the costliest first"
    );
    assert!(one["definition"].as_str().unwrap().contains("fork"));

    // Somebody else sees nothing of it.
    let bob = w
        .api
        .get_as("dev-bob", "/api/v1/coach/weaknesses?state=all")
        .await
        .expect(200);
    assert!(bob["weaknesses"].as_array().unwrap().is_empty());

    // Bad questions.
    w.api
        .get_as("dev-alice", "/api/v1/coach/weaknesses?state=nonsense")
        .await
        .expect(400);
    w.api
        .get_as("dev-alice", "/api/v1/coach/weaknesses?opponent=nobody")
        .await
        .expect(400);
    w.api
        .get_as("dev-alice", "/api/v1/coach/weaknesses/NOT_A_CATEGORY")
        .await
        .expect(404);
    w.api.get("/api/v1/coach/weaknesses").await.expect(401);
}

#[tokio::test]
async fn too_few_games_say_so_instead_of_guessing() {
    let w = world(true, |_| {});
    for n in 0..3 {
        w.store
            .save_classification(&seeded(n, 1 + n as i64, 2, 2))
            .await
            .unwrap();
    }
    let list = w
        .api
        .get_as("dev-alice", "/api/v1/coach/weaknesses")
        .await
        .expect(200);
    assert!(list["weaknesses"].as_array().unwrap().is_empty());
    assert_eq!(list["counts"]["INSUFFICIENT_DATA"], 1);
    let all = w
        .api
        .get_as(
            "dev-alice",
            "/api/v1/coach/weaknesses?state=insufficient_data",
        )
        .await
        .expect(200);
    assert_eq!(all["weaknesses"][0]["state"], "INSUFFICIENT_DATA");
    assert!(
        all["weaknesses"][0]["reasons"][0]
            .as_str()
            .unwrap()
            .contains("20")
    );
}

#[tokio::test]
async fn the_worker_leaves_counters_for_every_move_of_the_people_in_a_game() {
    use chess_server::coach::ANALYSIS_VERSION;
    use chess_server::coach::counters::Category;
    let w = world(true, |_| {});
    w.store
        .save_match(&match_record("m1", &GAME))
        .await
        .unwrap();
    assert_eq!(w.work().await, 1);
    let since = Utc::now().naive_utc() - Duration::days(1);
    let alice = w
        .store
        .counters_of("alice", ANALYSIS_VERSION, since)
        .await
        .unwrap();
    let accuracy: u32 = alice
        .iter()
        .filter(|r| r.category == Category::Accuracy)
        .map(|r| r.opportunities)
        .sum();
    assert_eq!(accuracy, 5, "White made five of the ten moves");
    let bob = w
        .store
        .counters_of("bob", ANALYSIS_VERSION, since)
        .await
        .unwrap();
    assert!(!bob.is_empty(), "and Black's moves are counted for Black");
}

/// A whole classified game of alice's: 20 moves, 2 failed; she was White, won, and reached +400.
fn played(id: usize, days: i64) -> chess_server::coach::Classification {
    use chess_server::coach::counters::{Category, Counter};
    use chess_server::coach::ports::Opponent;
    use chess_server::coach::style::{GameStyle, Score};
    use chess_server::coach::summary::Phase;
    let mut c = seeded(id, days, 0, 0);
    c.counters = vec![Counter {
        subject: "alice".into(),
        category: Category::Accuracy,
        opponent: Opponent::Human,
        phase: Phase::Middlegame,
        opportunities: 20,
        failures: 2,
        loss_sum: 30.0,
    }];
    c.styles = vec![GameStyle {
        subject: "alice".into(),
        white: true,
        opponent: Opponent::Human,
        played_on: c.played_at,
        result: Some(Score::Win),
        moves: 20 + (id as u32 % 5),
        accuracy: Some(80.0 + (id % 7) as f64),
        avg_think_ms: Some(3000),
        best_eval: 400,
        worst_eval: -50,
        captures: 3,
        queens_off_ply: Some(24),
        castled_on_move: Some(6),
        sharp_moves: 6,
        sharp_failures: 1,
        quiet_moves: 14,
        quiet_failures: 1,
        first_san: Some("e4".into()),
        vs_san: None,
    }];
    c
}

#[tokio::test]
async fn the_style_and_the_overview_say_what_they_rest_on() {
    let w = world(true, |_| {});
    for n in 0..24 {
        w.store
            .save_classification(&played(n, 1 + (n as i64 % 28)))
            .await
            .unwrap();
    }
    let style = w
        .api
        .get_as("dev-alice", "/api/v1/coach/style")
        .await
        .expect(200);
    let human = &style["byOpponent"][0];
    assert_eq!(
        (human["opponent"].as_str(), human["games"].as_u64()),
        (Some("HUMAN"), Some(24))
    );
    assert_eq!(human["asWhite"]["wins"], 24);
    let metrics = human["metrics"].as_array().unwrap();
    let get = |key: &str| metrics.iter().find(|m| m["key"] == key).unwrap();
    assert_eq!(get("conversion")["n"], 24);
    assert_eq!(get("conversion")["value"], 1.0);
    assert_eq!(get("resilience")["n"], 0);
    assert!(
        get("resilience")["value"].is_null(),
        "no game reached a lost position: nothing to say"
    );
    assert_eq!(get("castledOnMove")["value"], 6.0);
    assert!(
        get("sharpFailureRate")["definition"]
            .as_str()
            .unwrap()
            .contains("capture")
    );
    assert_eq!(human["openingAsWhite"][0]["move"], "e4");

    let overview = w
        .api
        .get_as("dev-alice", "/api/v1/coach/overview")
        .await
        .expect(200);
    let acc = &overview["accuracy"][0];
    assert_eq!(acc["moves"], 480);
    assert!((acc["mistakeRate"].as_f64().unwrap() - 0.1).abs() < 1e-9);
    assert_eq!(acc["reference"]["provisional"], true);
    assert!(acc["interval"]["low"].as_f64().unwrap() < 0.1);
    assert!(acc["accuracyFigure"].as_f64().unwrap() > 70.0);
    assert!(
        overview["strengths"].as_array().unwrap().is_empty(),
        "nothing is a strength against a placeholder"
    );
    assert!(overview["method"]["minimumOpportunities"].as_u64() == Some(20));

    // Only your own.
    let bob = w
        .api
        .get_as("dev-bob", "/api/v1/coach/style")
        .await
        .expect(200);
    assert!(bob["byOpponent"].as_array().unwrap().is_empty());
    w.api
        .get_as("dev-alice", "/api/v1/coach/style?opponent=nobody")
        .await
        .expect(400);

    let metrics = w
        .api
        .get_as("dev-alice", "/api/v1/coach/metrics")
        .await
        .expect(200);
    assert_eq!(metrics["style"].as_array().unwrap().len(), 15);
    assert!(
        metrics["notRecorded"]
            .as_str()
            .unwrap()
            .contains("opening table")
    );
    w.api.get("/api/v1/coach/overview").await.expect(401);
}

// ------------------------------------------------------------------------------------------------ imported games

fn days_ago(n: i64) -> String {
    (Utc::now() - Duration::days(n))
        .format("%Y.%m.%d")
        .to_string()
}

fn pgn(white: &str, black: &str, date: &str, result: &str, movetext: &str) -> String {
    format!(
        "[Event \"Casual\"]\n[White \"{white}\"]\n[Black \"{black}\"]\n[Date \"{date}\"]\n[Result \"{result}\"]\n\n{movetext} {result}\n"
    )
}

const ITALIAN: &str = "1. e4 e5 2. Nf3 Nc6 3. Bc4 Bc5 4. c3 Nf6 5. d3 d6 6. O-O O-O";
const SPANISH: &str = "1. e4 e5 2. Nf3 Nc6 3. Bb5 a6 4. Ba4 Nf6 5. O-O Be7 6. Re1 b5";

fn import_body(text: &str, who: &str) -> String {
    serde_json::json!({ "pgn": text, "asName": who }).to_string()
}

#[tokio::test]
async fn an_imported_game_is_analysed_counted_as_its_own_kind_and_can_be_deleted() {
    use chess_server::coach::ANALYSIS_VERSION;
    use chess_server::coach::ports::Opponent;
    let w = world(true, |_| {});
    let file = format!(
        "{}\n{}",
        pgn("Ann", "Bob", &days_ago(3), "1/2-1/2", ITALIAN),
        pgn("Bob", "Ann", &days_ago(2), "1-0", SPANISH)
    );
    let r = w
        .api
        .post_as(
            "dev-alice",
            "/api/v1/coach/imports",
            &import_body(&file, "ann"),
        )
        .await
        .expect(200);
    assert_eq!(
        (
            r["imported"].as_u64(),
            r["duplicates"].as_u64(),
            r["refused"].as_u64()
        ),
        (Some(2), Some(0), Some(0)),
        "{r}"
    );
    assert_eq!(r["kept"], 2);
    assert_eq!(r["results"][0]["yourSide"], "white");
    assert_eq!(
        r["results"][1]["yourSide"], "black",
        "she was the second game's Black"
    );
    let first = r["results"][0]["id"].as_str().unwrap().to_string();

    // The same file again keeps nothing new.
    let again = w
        .api
        .post_as(
            "dev-alice",
            "/api/v1/coach/imports",
            &import_body(&file, "ann"),
        )
        .await
        .expect(200);
    assert_eq!(
        (again["imported"].as_u64(), again["duplicates"].as_u64()),
        (Some(0), Some(2))
    );
    assert_eq!(again["kept"], 2);

    // Waiting, for her only.
    let list = w
        .api
        .get_as("dev-alice", "/api/v1/coach/imports")
        .await
        .expect(200);
    let games = list["games"].as_array().unwrap();
    assert_eq!(games.len(), 2);
    assert!(games.iter().all(|g| g["status"] == "WAITING"));
    assert_eq!(
        games[0]["result"], "loss",
        "newest first: she lost as Black"
    );
    assert_eq!(games[1]["result"], "draw");
    assert_eq!(
        w.api
            .get_as("dev-alice", "/api/v1/coach/status")
            .await
            .expect(200)["waiting"],
        2
    );
    assert_eq!(
        w.api
            .get_as("dev-bob", "/api/v1/coach/imports")
            .await
            .expect(200)["games"]
            .as_array()
            .unwrap()
            .len(),
        0
    );

    assert_eq!(w.work().await, 2);
    let list = w
        .api
        .get_as("dev-alice", "/api/v1/coach/imports")
        .await
        .expect(200);
    assert!(
        list["games"]
            .as_array()
            .unwrap()
            .iter()
            .all(|g| g["status"] == "ANALYSED")
    );
    let status = w
        .api
        .get_as("dev-alice", "/api/v1/coach/status")
        .await
        .expect(200);
    assert_eq!(
        (status["analysed"].as_u64(), status["waiting"].as_u64()),
        (Some(2), Some(0))
    );

    // Read like any game, by its owner only.
    let one = w
        .api
        .get_as(
            "dev-alice",
            &format!("/api/v1/coach/games/imported/{first}"),
        )
        .await
        .expect(200);
    assert_eq!(
        (one["yourSide"].as_str(), one["plies"].as_u64()),
        (Some("white"), Some(12))
    );
    assert_eq!(
        one["summary"]["white"]["timedMoves"], 0,
        "an imported game has no thinking times"
    );
    w.api
        .get_as(
            "dev-alice",
            &format!("/api/v1/coach/games/imported/{first}/findings"),
        )
        .await
        .expect(200);
    w.api
        .get_as("dev-bob", &format!("/api/v1/coach/games/imported/{first}"))
        .await
        .expect(404);

    // Her counters are of the imported kind, and nobody else's.
    let since = Utc::now().naive_utc() - Duration::days(30);
    let rows = w
        .store
        .counters_of("alice", ANALYSIS_VERSION, since)
        .await
        .unwrap();
    assert!(!rows.is_empty());
    assert!(rows.iter().all(|r| r.opponent == Opponent::Imported));
    assert!(
        w.store
            .counters_of("bob", ANALYSIS_VERSION, since)
            .await
            .unwrap()
            .is_empty()
    );

    // Deleting: not for someone else, then for her, then gone.
    let url = format!("/api/v1/coach/imports/{first}");
    let del = |token: &'static str, url: String| {
        let api = &w.api;
        async move {
            api.send_as(token, axum::http::Method::DELETE, &url, None)
                .await
        }
    };
    del("dev-bob", url.clone()).await.expect(404);
    assert_eq!(
        del("dev-alice", url.clone()).await.expect(200)["deleted"],
        first.as_str()
    );
    del("dev-alice", url).await.expect(404);
    w.api
        .get_as(
            "dev-alice",
            &format!("/api/v1/coach/games/imported/{first}"),
        )
        .await
        .expect(404);
    let after = w
        .api
        .get_as("dev-alice", "/api/v1/coach/status")
        .await
        .expect(200);
    assert_eq!(after["analysed"], 1);
    let left: u32 = w
        .store
        .counters_of("alice", ANALYSIS_VERSION, since)
        .await
        .unwrap()
        .iter()
        .filter(|r| r.category == chess_server::coach::counters::Category::Accuracy)
        .map(|r| r.opportunities)
        .sum();
    assert_eq!(left, 6, "only the second game's six moves of hers are left");
}

#[tokio::test]
async fn games_that_cannot_be_trusted_are_refused_one_by_one_with_the_reason() {
    let w = world(true, |_| {});
    let illegal = pgn(
        "Ann",
        "Bob",
        &days_ago(3),
        "1-0",
        "1. e4 e5 2. Ke3 Nc6 3. Nf3 Nf6 4. Nc3 d6 5. d4 exd4",
    );
    let file = [
        pgn("Ann", "Bob", &days_ago(3), "1/2-1/2", ITALIAN),
        illegal,
        pgn("Cat", "Dan", &days_ago(3), "1-0", SPANISH),
        pgn("Ann", "Bob", &days_ago(-5), "1-0", SPANISH),
        pgn("Ann", "Bob", &days_ago(200), "1-0", SPANISH),
        pgn("Ann", "Bob", &days_ago(3), "1-0", "1. e4 e5 2. Nf3 Nc6"),
        pgn("Ann", "Bob", &days_ago(3), "*", SPANISH),
    ]
    .join("\n");
    let r = w
        .api
        .post_as(
            "dev-alice",
            "/api/v1/coach/imports",
            &import_body(&file, "Ann"),
        )
        .await
        .expect(200);
    assert_eq!(
        (r["imported"].as_u64(), r["refused"].as_u64()),
        (Some(1), Some(6)),
        "{r}"
    );
    let results = r["results"].as_array().unwrap();
    assert_eq!(results.len(), 7);
    for (i, g) in results.iter().enumerate().skip(1) {
        assert_eq!(g["status"], "refused", "game {}: {g}", i + 1);
        assert!(
            g["reason"].as_str().is_some_and(|s| !s.is_empty()),
            "a reason for game {}",
            i + 1
        );
    }
    assert!(
        results[1]["reason"].as_str().unwrap().contains("Ke3"),
        "names the move"
    );
    assert!(
        results[2]["reason"]
            .as_str()
            .unwrap()
            .contains("not one of the players")
    );
    assert_eq!(
        w.api
            .get_as("dev-alice", "/api/v1/coach/imports")
            .await
            .expect(200)["games"]
            .as_array()
            .unwrap()
            .len(),
        1,
        "only the good game was kept"
    );
}

#[tokio::test]
async fn a_bad_request_or_a_hostile_file_is_refused_whole() {
    let w = world(true, |_| {});
    let post = |body: String| {
        let api = &w.api;
        async move {
            api.post_as("dev-alice", "/api/v1/coach/imports", &body)
                .await
        }
    };
    let good = pgn("Ann", "Bob", &days_ago(3), "1/2-1/2", ITALIAN);
    post(serde_json::json!({ "pgn": good }).to_string())
        .await
        .expect(400);
    post(serde_json::json!({ "pgn": good, "asName": "Ann", "asColor": "white" }).to_string())
        .await
        .expect(400);
    post(serde_json::json!({ "pgn": good, "asColor": "green" }).to_string())
        .await
        .expect(400);
    post(serde_json::json!({ "pgn": "  ", "asName": "Ann" }).to_string())
        .await
        .expect(400);
    post(serde_json::json!({ "pgn": good, "asName": "Ann", "extra": 1 }).to_string())
        .await
        .expect(400);
    // Text that is no game at all is refused, as a game or as a file, and nothing is kept.
    for text in ["this is not a game at all".to_string(), "[".repeat(300_000)] {
        let r = post(import_body(&text, "Ann")).await;
        assert!([200, 400].contains(&r.status.as_u16()), "{}", r.body);
        assert_eq!(r.json["imported"].as_u64().unwrap_or(0), 0);
    }
    // A file of more games than one call takes.
    let many = good.repeat(51);
    post(import_body(&many, "Ann")).await.expect(400);
    // Larger than the API reads at all.
    post(import_body(&"x".repeat(1_200_000), "Ann"))
        .await
        .expect(400);
    // Deep, unbalanced variations and comments do not hang or crash.
    let nasty = format!(
        "[White \"Ann\"]\n[Black \"Bob\"]\n[Date \"{}\"]\n[Result \"1-0\"]\n\n1. e4 {}",
        days_ago(3),
        "(".repeat(100_000)
    );
    let r = post(import_body(&nasty, "Ann")).await;
    assert!(
        r.status.as_u16() == 200 || r.status.as_u16() == 422,
        "{}",
        r.status
    );
    assert_eq!(
        w.api
            .get_as("dev-alice", "/api/v1/coach/imports")
            .await
            .expect(200)["games"]
            .as_array()
            .unwrap()
            .len(),
        0
    );
    // Not signed in.
    w.api
        .post("/api/v1/coach/imports", &import_body(&good, "Ann"))
        .await
        .expect(401);
    w.api.get("/api/v1/coach/imports").await.expect(401);
}

#[tokio::test]
async fn nobody_keeps_more_imported_games_than_the_limit() {
    let w = world(true, |c| c.coach.import_max_games = 1);
    let file = format!(
        "{}\n{}",
        pgn("Ann", "Bob", &days_ago(3), "1/2-1/2", ITALIAN),
        pgn("Ann", "Bob", &days_ago(2), "1-0", SPANISH)
    );
    let r = w
        .api
        .post_as(
            "dev-alice",
            "/api/v1/coach/imports",
            &import_body(&file, "Ann"),
        )
        .await
        .expect(200);
    assert_eq!(
        (r["imported"].as_u64(), r["refused"].as_u64()),
        (Some(1), Some(1)),
        "{r}"
    );
    assert!(
        r["results"][1]["reason"]
            .as_str()
            .unwrap()
            .contains("Delete some first")
    );
    assert_eq!(r["limit"], 1);
    // Another person has their own allowance.
    let b = w
        .api
        .post_as(
            "dev-bob",
            "/api/v1/coach/imports",
            &import_body(&file, "Bob"),
        )
        .await
        .expect(200);
    assert_eq!(b["imported"], 1);
}

#[tokio::test]
async fn importing_says_why_it_cannot_when_the_coach_cannot() {
    let body = import_body(&pgn("Ann", "Bob", &days_ago(3), "1/2-1/2", ITALIAN), "Ann");
    let w = world(false, |_| {});
    let r = w
        .api
        .post_as("dev-alice", "/api/v1/coach/imports", &body)
        .await
        .expect(409);
    assert!(r.to_string().contains("database"));
    w.api
        .get_as("dev-alice", "/api/v1/coach/imports")
        .await
        .expect(409);
    let off = world(true, |c| c.coach.enabled = false);
    let r = off
        .api
        .post_as("dev-alice", "/api/v1/coach/imports", &body)
        .await
        .expect(409);
    assert!(r.to_string().contains("CHESS_COACH_ENABLED"));
}

// ------------------------------------------------------------------------------------------------ the plan

/// A puzzle of alice's for the move at `ply` (counted from 0, as puzzles count) of a seeded game.
fn puzzle_for(game: usize, ply: u32) -> PuzzleRecord {
    let now = Utc::now().naive_utc();
    PuzzleRecord {
        id: uuid::Uuid::new_v4().to_string(),
        subject: "alice".into(),
        source_kind: "MATCH".into(),
        source_id: format!("seed{game}"),
        ply,
        game_date: now.date(),
        fen: Position::start().fen(),
        side: "WHITE".into(),
        played_uci: "g2g4".into(),
        played_san: "g4".into(),
        kind: "MISTAKE".into(),
        loss_cp: 250,
        solution_uci: "e2e4".into(),
        solution_san: "e4".into(),
        accepted: vec!["e2e4".into()],
        line_san: vec![],
        depth: 12,
        status: "NEW".into(),
        attempts: 0,
        created_for: now.date(),
        created_at: now,
        solved_at: None,
    }
}

#[tokio::test]
async fn the_plan_follows_the_weakness_counts_what_was_done_and_never_claims_a_cause() {
    let w = world(true, |_| {});
    // Nothing measured: no plan, and nothing is kept, so one can come later in the week.
    let empty = w
        .api
        .get_as("dev-alice", "/api/v1/coach/plan")
        .await
        .expect(200);
    assert!(empty["plan"].is_null(), "{empty}");
    assert!(
        empty["reason"]
            .as_str()
            .unwrap()
            .contains("Nothing stands out")
    );
    w.api.get("/api/v1/coach/plan").await.expect(401);

    for n in 0..30 {
        w.store
            .save_classification(&seeded(n, 1 + (n as i64 % 25), 3, 2))
            .await
            .unwrap();
    }
    // Four puzzles of hers sit on forks she missed (the finding at ply 10 is the puzzle at ply 9); one sits on no finding at all.
    let matching: Vec<PuzzleRecord> = (0..4).map(|g| puzzle_for(g, 9)).collect();
    let stray = puzzle_for(0, 20);
    let mut all = matching.clone();
    all.push(stray.clone());
    w.store.insert_puzzles(&all).await.unwrap();

    let made = w
        .api
        .get_as("dev-alice", "/api/v1/coach/plan")
        .await
        .expect(200);
    let plan = &made["plan"];
    assert!(plan.is_object(), "{made}");
    assert_eq!(plan["focus"].as_array().unwrap().len(), 1);
    let focus = &plan["focus"][0];
    assert_eq!(focus["category"], "MISSED_FORK");
    assert_eq!(focus["opponent"], "HUMAN");
    assert_eq!(focus["change"]["before"]["opportunities"], 90);
    assert_eq!(focus["change"]["since"]["opportunities"], 0);
    assert_eq!(focus["change"]["verdict"], "TOO_FEW");
    assert!(
        focus["change"]["notCausal"]
            .as_str()
            .unwrap()
            .contains("does not show that the plan caused")
    );
    assert!(plan["notCausal"].is_string());
    let items = plan["items"].as_array().unwrap();
    assert_eq!(
        items
            .iter()
            .map(|i| i["kind"].as_str().unwrap())
            .collect::<Vec<_>>(),
        vec!["PUZZLES", "REVIEW", "PLAY"]
    );
    let puzzles = &items[0];
    assert_eq!(
        (puzzles["target"].as_u64(), puzzles["progress"].as_u64()),
        (Some(3), Some(0))
    );
    let offered: Vec<&str> = puzzles["puzzleIds"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    assert_eq!(offered.len(), 3, "as many as are asked for");
    assert!(
        !offered.contains(&stray.id.as_str()),
        "a puzzle on no finding is not offered"
    );
    assert!(
        offered
            .iter()
            .all(|id| matching.iter().any(|m| m.id == *id))
    );
    assert_eq!(
        items[1]["moves"].as_array().unwrap().len(),
        3,
        "the review shows the costliest moves"
    );
    assert_eq!(items[1]["moves"][0]["kind"], "match");
    assert!(items.iter().all(|i| i["status"] == "OPEN"));

    // The same week again is the same plan.
    let again = w
        .api
        .get_as("dev-alice", "/api/v1/coach/plan")
        .await
        .expect(200);
    assert_eq!(again["plan"]["id"], plan["id"]);
    // Nobody else sees it, or gets one from it.
    let bob = w
        .api
        .get_as("dev-bob", "/api/v1/coach/plan")
        .await
        .expect(200);
    assert!(bob["plan"].is_null());

    // Solving two matching puzzles counts; one solved before the plan, and the stray one, do not.
    let later = Utc::now().naive_utc() + Duration::seconds(2);
    for p in &matching[..2] {
        w.store
            .save_puzzle_progress(&p.id, "SOLVED", 1, Some(later))
            .await
            .unwrap();
    }
    w.store
        .save_puzzle_progress(
            &matching[2].id,
            "SOLVED",
            1,
            Some(Utc::now().naive_utc() - Duration::days(2)),
        )
        .await
        .unwrap();
    w.store
        .save_puzzle_progress(&stray.id, "SOLVED", 1, Some(later))
        .await
        .unwrap();
    let part = w
        .api
        .get_as("dev-alice", "/api/v1/coach/plan")
        .await
        .expect(200);
    let p = &part["plan"]["items"][0];
    assert_eq!(
        (p["progress"].as_u64(), p["status"].as_str()),
        (Some(2), Some("OPEN")),
        "{p}"
    );
    w.store
        .save_puzzle_progress(&matching[3].id, "SOLVED", 1, Some(later))
        .await
        .unwrap();
    let full = w
        .api
        .get_as("dev-alice", "/api/v1/coach/plan")
        .await
        .expect(200);
    assert_eq!(full["plan"]["items"][0]["status"], "DONE");

    // Games played since the plan began: two against people, one of which has plenty of chances and no failures.
    w.store
        .save_classification(&seeded(100, 0, 3, 0))
        .await
        .unwrap();
    w.store
        .save_classification(&seeded(101, 0, 12, 0))
        .await
        .unwrap();
    let played = w
        .api
        .get_as("dev-alice", "/api/v1/coach/plan")
        .await
        .expect(200);
    let play = &played["plan"]["items"][2];
    assert_eq!(
        (play["progress"].as_u64(), play["status"].as_str()),
        (Some(2), Some("DONE")),
        "{play}"
    );
    let change = &played["plan"]["focus"][0]["change"];
    assert_eq!(change["since"]["opportunities"], 15);
    assert_eq!(change["verdict"], "LOWER", "{change}");
    assert!(change["text"].as_str().unwrap().contains("do not overlap"));

    // A review is ticked by hand; the others are counted, so ticking them is refused.
    let review = played["plan"]["items"][1]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let puzzle_item = played["plan"]["items"][0]["id"]
        .as_str()
        .unwrap()
        .to_string();
    w.api
        .post_as(
            "dev-alice",
            &format!("/api/v1/coach/plan/items/{puzzle_item}/done"),
            "",
        )
        .await
        .expect(409);
    w.api
        .post_as(
            "dev-bob",
            &format!("/api/v1/coach/plan/items/{review}/done"),
            "",
        )
        .await
        .expect(404);
    w.api
        .post_as("dev-alice", "/api/v1/coach/plan/items/nope/done", "")
        .await
        .expect(404);
    let ticked = w
        .api
        .post_as(
            "dev-alice",
            &format!("/api/v1/coach/plan/items/{review}/done"),
            "",
        )
        .await
        .expect(200);
    assert_eq!(ticked["status"], "DONE");
    assert_eq!(
        w.api
            .get_as("dev-alice", "/api/v1/coach/plan")
            .await
            .expect(200)["plan"]["items"][1]["status"],
        "DONE"
    );
    let skipped = w
        .api
        .post_as(
            "dev-alice",
            &format!("/api/v1/coach/plan/items/{review}/skip"),
            "",
        )
        .await
        .expect(200);
    assert_eq!(skipped["status"], "SKIPPED");
    assert_eq!(
        w.api
            .get_as("dev-alice", "/api/v1/coach/plan")
            .await
            .expect(200)["plan"]["items"][1]["status"],
        "SKIPPED"
    );

    // Reading an earlier week.
    let monday = made["plan"]["weekStart"].as_str().unwrap().to_string();
    let same = w
        .api
        .get_as("dev-alice", &format!("/api/v1/coach/plan?week={monday}"))
        .await
        .expect(200);
    assert_eq!(same["plan"]["id"], plan["id"]);
    w.api
        .get_as("dev-alice", "/api/v1/coach/plan?week=2020-01-06")
        .await
        .expect(404);
    w.api
        .get_as("dev-alice", "/api/v1/coach/plan?week=2020-01-07")
        .await
        .expect(400);
    w.api
        .get_as("dev-alice", "/api/v1/coach/plan?week=soon")
        .await
        .expect(400);
}

#[tokio::test]
async fn the_plan_says_why_it_is_not_there_when_the_coach_is_not() {
    let w = world(false, |_| {});
    let r = w
        .api
        .get_as("dev-alice", "/api/v1/coach/plan")
        .await
        .expect(409);
    assert!(r.to_string().contains("database"));
    let off = world(true, |c| c.coach.enabled = false);
    off.api
        .get_as("dev-alice", "/api/v1/coach/plan")
        .await
        .expect(409);
    off.api
        .post_as("dev-alice", "/api/v1/coach/plan/items/x/skip", "")
        .await
        .expect(409);
}
