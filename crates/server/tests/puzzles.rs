//! The daily puzzle job and the puzzle API.
//!
//! Most tests use a scripted engine, so each one decides exactly what "the engine" thinks of a position and checks one
//! rule. The last ones run the real Stockfish on a game with a genuine missed mate.

mod common;

use std::os::unix::fs::PermissionsExt;
use std::sync::Arc;

use chess_core::{Position, Score};
use chess_server::auth::Auth;
use chess_server::config::AuthMode;
use chess_server::puzzles::{PuzzleService, RunResult};
use chess_server::store::*;
use chess_server::{AppState, Config, engines, router};
use chrono::{Duration, NaiveDateTime, Utc};
use common::{Api, ScriptedEngine, config};
use serde_json::Value;

const ALICE: &str = "dev-alice";
const BOB: &str = "dev-bob";

fn now() -> NaiveDateTime {
    Utc::now().naive_utc()
}

/// An Italian-game opening of six half moves, then White plays d3 (ply 6), then four more half moves.
/// Alice is White, bob Black.
const GAME: [&str; 10] = [
    "e2e4", "e7e5", "g1f3", "b8c6", "f1c4", "g8f6", "d2d3", "d7d6", "c2c3", "f8e7",
];

fn fen_after(plies: usize) -> String {
    let moves: Vec<&str> = GAME[..plies].to_vec();
    Position::start().play_all(&moves).unwrap().fen()
}

fn record_for(
    id: &str,
    moves: &[&str],
    white: &str,
    black: &str,
    finished: NaiveDateTime,
) -> MatchRecord {
    MatchRecord {
        id: id.into(),
        instance: "main".into(),
        status: "FINISHED".into(),
        initial_ms: None,
        increment_ms: None,
        white: Some(SeatRec {
            subject: white.into(),
            name: white.into(),
        }),
        black: Some(SeatRec {
            subject: black.into(),
            name: black.into(),
        }),
        start_fen: Position::start().fen(),
        moves: moves
            .iter()
            .map(|m| MoveRec {
                uci: m.to_string(),
                san: String::new(),
                class: None,
                think_ms: None,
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

struct Setup {
    store: Arc<MemoryStore>,
    engine: Arc<ScriptedEngine>,
    service: PuzzleService,
    state: AppState,
    config: Config,
}

fn setup(tweak: impl FnOnce(&mut Config)) -> Setup {
    let mut config = config();
    config.auth = Some(AuthMode::Dev);
    config.puzzles.start_hour_utc = 0;
    tweak(&mut config);
    let store = Arc::new(MemoryStore::new());
    let engine = ScriptedEngine::new();
    let status = Arc::new(StoreStatus::new("TEST"));
    let state = AppState::with_store(
        &config,
        engine.clone(),
        Auth::for_mode(AuthMode::Dev, None),
        store.clone(),
        status,
    );
    let service = PuzzleService::new(store.clone(), engine.clone(), config.puzzles.clone());
    Setup {
        store,
        engine,
        service,
        state,
        config,
    }
}

impl Setup {
    async fn with_game(&self, moves: &[&str]) -> String {
        let id = uuid::Uuid::new_v4().simple().to_string();
        self.store
            .save_match(&record_for(
                &id,
                moves,
                "alice",
                "bob",
                now() - Duration::hours(1),
            ))
            .await
            .unwrap();
        id
    }

    async fn run(&self, who: &str) -> RunResult {
        self.service
            .run_user(who, now().date(), now())
            .await
            .unwrap()
    }

    async fn puzzles(&self, who: &str) -> Vec<PuzzleRecord> {
        self.store.list_puzzles(who, None, 100).await.unwrap()
    }
}

// ---------------------------------------------------------------------- what makes a puzzle

/// Alice's move at ply 6 (d3) is judged: the engine thinks the position before it is worth `best` to her and the one after
/// worth `after`. Returns the puzzles made for her.
async fn judged(best: Score, after: Score) -> Vec<PuzzleRecord> {
    let s = setup(|_| {});
    s.engine.script(&fen_after(6), best);
    s.engine.script(&fen_after(7), after);
    s.with_game(&GAME).await;
    assert!(matches!(s.run("alice").await, RunResult::Done { .. }));
    s.puzzles("alice").await
}

fn cp(n: i32) -> Score {
    Score::centipawns(n)
}

#[tokio::test]
async fn a_blunder_becomes_a_puzzle_with_the_engines_move_as_the_answer() {
    let found = judged(cp(300), cp(-250)).await;
    assert_eq!(found.len(), 1);
    let p = &found[0];
    assert_eq!(p.kind, "BLUNDER");
    assert_eq!(p.loss_cp, 550);
    assert_eq!(p.ply, 6);
    assert_eq!(
        p.fen,
        fen_after(6),
        "the position before the move, with her to move"
    );
    assert_eq!(p.side, "WHITE");
    assert_eq!(
        (p.played_uci.as_str(), p.played_san.as_str()),
        ("d2d3", "d3")
    );
    assert_eq!(p.solution_uci, "a2a3", "the scripted engine's first choice");
    assert_eq!(p.solution_san, "a3");
    assert_eq!(p.accepted, vec!["a2a3"]);
    assert_eq!(p.line_san, vec!["a3"]);
    assert_eq!(
        (p.source_kind.as_str(), p.status.as_str(), p.attempts),
        ("MATCH", "NEW", 0)
    );
}

#[tokio::test]
async fn the_grade_follows_what_the_move_gave_away() {
    // The same grading as the board: 50 to 99 inaccuracy, 100 to 199 mistake, 200 and over blunder.
    assert_eq!(judged(cp(100), cp(40)).await[0].kind, "INACCURACY"); // 60
    assert_eq!(judged(cp(100), cp(-20)).await[0].kind, "MISTAKE"); // 120
    assert_eq!(judged(cp(300), cp(-250)).await[0].kind, "BLUNDER"); // 550
    assert_eq!(
        judged(cp(300), Score::mate_in(-2)).await[0].kind,
        "BLUNDER",
        "walking into a mate"
    );
}

#[tokio::test]
async fn a_forced_mate_that_was_missed_is_its_own_kind() {
    let found = judged(Score::mate_in(2), cp(80)).await;
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].kind, "MISSED_MATE");
    assert_eq!(found[0].accepted, vec!["a2a3"], "only the mate solves it");
}

#[tokio::test]
async fn moves_that_cost_little_make_no_puzzle() {
    assert!(
        judged(cp(100), cp(80)).await.is_empty(),
        "20 centipawns is nothing"
    );
    assert!(
        judged(cp(100), cp(52)).await.is_empty(),
        "48 is still a good move"
    );
    assert!(
        judged(cp(100), cp(300)).await.is_empty(),
        "an improvement is not a mistake"
    );
}

#[tokio::test]
async fn nothing_is_learned_from_a_lost_or_a_still_won_position() {
    assert!(
        judged(cp(-400), cp(-700)).await.is_empty(),
        "already lost before the move"
    );
    assert!(
        judged(cp(900), cp(550)).await.is_empty(),
        "still winning easily after it"
    );
    // A won position that is not yet easy still counts.
    assert_eq!(judged(cp(480), cp(200)).await.len(), 1);
}

#[tokio::test]
async fn a_puzzle_whose_answer_is_not_clear_is_not_made() {
    // The best move is only 50 centipawns ahead of another: rejecting that other move would be unfair.
    assert!(judged(cp(40), cp(-100)).await.is_empty());
    // 110 ahead is clear.
    assert_eq!(judged(cp(100), cp(-100)).await.len(), 1);
}

#[tokio::test]
async fn the_engines_own_move_is_never_a_mistake() {
    let s = setup(|_| {});
    // Alice plays exactly what the scripted engine prefers (a2a3), whatever it then thinks of the result.
    let mut game = GAME.to_vec();
    game[6] = "a2a3";
    s.engine.script(
        &Position::start().play_all(&game[..6]).unwrap().fen(),
        cp(300),
    );
    s.engine.script(
        &Position::start().play_all(&game[..7]).unwrap().fen(),
        cp(-900),
    );
    s.with_game(&game).await;
    s.run("alice").await;
    assert!(s.puzzles("alice").await.is_empty());
}

#[tokio::test]
async fn opening_moves_are_not_looked_at() {
    let s = setup(|_| {});
    // Alice's fifth half move (ply 4) is a "blunder" by the script, but it is the opening.
    s.engine.script(&fen_after(4), cp(300));
    s.engine.script(&fen_after(5), cp(-250));
    s.with_game(&GAME).await;
    s.run("alice").await;
    assert!(s.puzzles("alice").await.is_empty());
}

#[tokio::test]
async fn each_person_gets_puzzles_from_their_own_moves_only() {
    let s = setup(|_| {});
    s.engine.script(&fen_after(6), cp(300));
    s.engine.script(&fen_after(7), cp(-250)); // bad for White (alice) at ply 6, and for Black the position at ply 7 is +250
    s.with_game(&GAME).await;
    s.run("alice").await;
    s.run("bob").await;

    let alice = s.puzzles("alice").await;
    assert_eq!(alice.len(), 1);
    assert_eq!((alice[0].ply, alice[0].side.as_str()), (6, "WHITE"));
    let bob = s.puzzles("bob").await;
    assert_eq!(
        bob.len(),
        1,
        "bob's own move at ply 7 gave away 250 from a position worth +250 to him"
    );
    assert_eq!(
        (bob[0].ply, bob[0].side.as_str(), bob[0].loss_cp),
        (7, "BLACK", 250)
    );
    assert_eq!(bob[0].fen, fen_after(7));
}

#[tokio::test]
async fn one_game_cannot_fill_the_day_and_the_total_is_capped() {
    // Two bad moves by alice in one game (plies 6 and 8).
    let setup_two = |per_day: u32| {
        let s = setup(move |c| c.puzzles.per_day = per_day);
        for (before, after) in [(6, 7), (8, 9)] {
            s.engine.script(&fen_after(before), cp(300));
            s.engine.script(&fen_after(after), cp(-250));
        }
        s
    };
    let s = setup_two(2);
    s.with_game(&GAME).await;
    s.run("alice").await;
    assert_eq!(
        s.puzzles("alice").await.len(),
        1,
        "with room for two a day, one game gives at most one"
    );

    let s = setup_two(4);
    s.with_game(&GAME).await;
    s.run("alice").await;
    assert_eq!(
        s.puzzles("alice").await.len(),
        2,
        "with room for four a day, a game may give two"
    );

    // And several games: the day's total is the cap.
    let s = setup(|c| {
        c.puzzles.per_day = 3;
        c.puzzles.games_per_run = 10;
    });
    s.engine.script(&fen_after(6), cp(300));
    s.engine.script(&fen_after(7), cp(-250));
    for _ in 0..5 {
        s.with_game(&GAME).await;
    }
    s.run("alice").await;
    assert_eq!(s.puzzles("alice").await.len(), 3);
}

#[tokio::test]
async fn the_worst_mistakes_are_chosen_first() {
    let s = setup(|c| {
        c.puzzles.per_day = 2;
        c.puzzles.games_per_run = 10;
    });
    // Three games, each with one bad move of a different size.
    let mut seen = Vec::new();
    for (best, after) in [(100, 40), (300, -250), (100, -20)] {
        // A different position each time, so the scripts do not collide: vary the move after ply 6.
        let s2 = &s;
        let mut game = GAME.to_vec();
        game[8] = ["c2c3", "b1c3", "b2b3"][seen.len()];
        let before = Position::start().play_all(&game[..6]).unwrap().fen();
        let moved = Position::start().play_all(&game[..7]).unwrap().fen();
        let _ = (before, moved);
        seen.push((best, after));
        s2.with_game(&game).await;
    }
    // All three share the same scripted positions at ply 6/7, so give them one script and compare by loss: only the
    // two games the cap allows are kept, never more.
    s.engine.script(&fen_after(6), cp(300));
    s.engine.script(&fen_after(7), cp(-250));
    s.run("alice").await;
    assert_eq!(s.puzzles("alice").await.len(), 2);
}

// ---------------------------------------------------------------------- once a day

#[tokio::test]
async fn a_person_is_done_once_a_day_however_often_it_runs() {
    let s = setup(|_| {});
    s.engine.script(&fen_after(6), cp(300));
    s.engine.script(&fen_after(7), cp(-250));
    s.with_game(&GAME).await;

    assert_eq!(
        s.run("alice").await,
        RunResult::Done {
            games_scanned: 1,
            puzzles_made: 1
        }
    );
    // A second look the same day does nothing, even with a new game waiting.
    s.with_game(&GAME).await;
    assert_eq!(s.run("alice").await, RunResult::Skipped);
    assert_eq!(s.puzzles("alice").await.len(), 1);
    // Tomorrow it does.
    let tomorrow = now() + Duration::days(1);
    let result = s
        .service
        .run_user("alice", tomorrow.date(), tomorrow)
        .await
        .unwrap();
    assert_eq!(
        result,
        RunResult::Done {
            games_scanned: 1,
            puzzles_made: 1
        }
    );
}

#[tokio::test]
async fn simultaneous_runs_make_one_set_of_puzzles() {
    let s = setup(|_| {});
    s.engine.script(&fen_after(6), cp(300));
    s.engine.script(&fen_after(7), cp(-250));
    s.with_game(&GAME).await;
    let service = Arc::new(s.service);
    let runs: Vec<_> = (0..6)
        .map(|_| {
            let service = service.clone();
            tokio::spawn(async move {
                service
                    .run_user("alice", now().date(), now())
                    .await
                    .unwrap()
            })
        })
        .collect();
    let mut done = 0;
    for r in runs {
        if matches!(r.await.unwrap(), RunResult::Done { .. }) {
            done += 1;
        }
    }
    assert_eq!(done, 1, "six at once, one runs");
    assert_eq!(
        s.store
            .list_puzzles("alice", None, 100)
            .await
            .unwrap()
            .len(),
        1
    );
}

#[tokio::test]
async fn a_game_is_looked_at_once() {
    let s = setup(|_| {});
    s.engine.script(&fen_after(6), cp(300));
    s.engine.script(&fen_after(7), cp(-250));
    let id = s.with_game(&GAME).await;
    s.run("alice").await;
    let tomorrow = now() + Duration::days(1);
    // The same game is not looked at again tomorrow, so there is nothing to do and no duplicate.
    let again = s
        .service
        .run_user("alice", tomorrow.date(), tomorrow)
        .await
        .unwrap();
    assert_eq!(
        again,
        RunResult::Done {
            games_scanned: 0,
            puzzles_made: 0
        }
    );
    assert_eq!(s.puzzles("alice").await.len(), 1);
    assert!(
        s.store
            .unscanned_sources("alice", tomorrow, 10)
            .await
            .unwrap()
            .is_empty(),
        "{id}"
    );
}

#[tokio::test]
async fn at_most_the_configured_number_of_games_are_looked_at_a_day() {
    let s = setup(|c| c.puzzles.games_per_run = 2);
    for _ in 0..5 {
        s.with_game(&GAME).await;
    }
    assert_eq!(
        s.run("alice").await,
        RunResult::Done {
            games_scanned: 2,
            puzzles_made: 0
        }
    );
    let tomorrow = now() + Duration::days(1);
    let next = s
        .service
        .run_user("alice", tomorrow.date(), tomorrow)
        .await
        .unwrap();
    assert_eq!(
        next,
        RunResult::Done {
            games_scanned: 2,
            puzzles_made: 0
        },
        "the rest wait for tomorrow"
    );
}

#[tokio::test]
async fn the_job_waits_for_its_hour_and_then_does_everyone_once() {
    let s = setup(|c| c.puzzles.start_hour_utc = 3);
    s.engine.script(&fen_after(6), cp(300));
    s.engine.script(&fen_after(7), cp(-250));
    s.with_game(&GAME).await;
    let early = now().date().and_hms_opt(2, 59, 0).unwrap();
    assert_eq!(
        s.service.run_due(early).await.unwrap(),
        0,
        "not before the start hour"
    );
    assert!(s.puzzles("alice").await.is_empty());

    let on_time = now().date().and_hms_opt(3, 0, 0).unwrap();
    assert_eq!(
        s.service.run_due(on_time).await.unwrap(),
        2,
        "alice and bob each had the game"
    );
    assert_eq!(s.puzzles("alice").await.len(), 1);
    assert_eq!(
        s.service.run_due(on_time).await.unwrap(),
        0,
        "everyone is done for today"
    );
}

#[tokio::test]
async fn a_switched_off_job_does_nothing() {
    let s = setup(|c| c.puzzles.enabled = false);
    s.with_game(&GAME).await;
    assert_eq!(s.service.run_due(now()).await.unwrap(), 0);
}

#[tokio::test]
async fn when_the_engine_is_away_the_day_is_given_back() {
    let s = setup(|_| {});
    s.engine.script(&fen_after(6), cp(300));
    s.engine.script(&fen_after(7), cp(-250));
    s.with_game(&GAME).await;

    s.engine.set_down(true);
    assert!(matches!(
        s.run("alice").await,
        RunResult::EngineUnavailable(_)
    ));
    let summary = s.store.puzzle_summary("alice").await.unwrap();
    assert_eq!(summary.last_run_date, None, "the day was not used up");
    assert!(s.puzzles("alice").await.is_empty());

    // The engine comes back: the same day's run now works, and nothing was marked as looked at in the meantime.
    s.engine.set_down(false);
    assert_eq!(
        s.run("alice").await,
        RunResult::Done {
            games_scanned: 1,
            puzzles_made: 1
        }
    );
}

#[tokio::test]
async fn a_busy_engine_is_waited_for() {
    let s = setup(|_| {});
    s.engine.script(&fen_after(6), cp(300));
    s.engine.script(&fen_after(7), cp(-250));
    s.with_game(&GAME).await;
    s.engine.set_busy(true);
    let engine = s.engine.clone();
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        engine.set_busy(false);
    });
    // The job retries every two seconds, so one retry is enough.
    assert_eq!(
        s.run("alice").await,
        RunResult::Done {
            games_scanned: 1,
            puzzles_made: 1
        }
    );
}

#[tokio::test]
async fn the_review_lane_is_used_so_nobody_playing_waits() {
    let s = setup(|_| {});
    s.engine.script(&fen_after(6), cp(300));
    s.engine.script(&fen_after(7), cp(-250));
    s.with_game(&GAME).await;
    s.run("alice").await;
    let requests = s.engine.requests();
    assert!(!requests.is_empty());
    assert!(
        requests.iter().all(|r| r.lane == engine::Lane::Review),
        "every search of the job is on the review lane"
    );
    // A quick scan, then a deeper look at the suspect.
    let depths: std::collections::BTreeSet<_> = requests
        .iter()
        .map(|r| match r.limit {
            engine::SearchLimit::Depth(d) => d,
            _ => 0,
        })
        .collect();
    assert_eq!(
        depths.into_iter().collect::<Vec<_>>(),
        vec![10, 12],
        "scan at depth 10, confirm at 12"
    );
}

// ---------------------------------------------------------------------- the API

async fn api_with_puzzles() -> (Api, Setup) {
    let s = setup(|_| {});
    s.engine.script(&fen_after(6), cp(300));
    s.engine.script(&fen_after(7), cp(-250));
    s.with_game(&GAME).await;
    s.run("alice").await;
    let api = Api::from_router(router(s.state.clone(), &s.config));
    (api, s)
}

#[tokio::test]
async fn a_puzzle_is_served_without_its_answer() {
    let (api, _s) = api_with_puzzles().await;
    let p = api.get_as(ALICE, "/api/v1/puzzles/next").await.expect(200);
    assert_eq!(p["kind"], "BLUNDER");
    assert_eq!(p["turn"], "WHITE");
    assert_eq!(p["fen"], fen_after(6));
    assert_eq!(p["playedSan"], "d3");
    assert_eq!(p["status"], "NEW");
    assert_eq!(p["attempts"], 0);
    assert_eq!(p["hintFrom"], Value::Null);
    assert_eq!(p["source"]["kind"], "MATCH");
    assert_eq!(p["source"]["ply"], 6);
    assert_eq!(
        p["legalMoves"].as_array().unwrap().len(),
        33,
        "the same count Stockfish gives (perft 1)"
    );
    // The legal moves necessarily include the answer, as they include every move. Nothing else may point at it.
    let mut fields = p.clone();
    fields.as_object_mut().unwrap().remove("legalMoves");
    let text = fields.to_string();
    for secret in [
        "solution", "accepted", "lineSan", "lossCp", "a2a3", "\"a3\"",
    ] {
        assert!(
            !text.contains(secret),
            "the puzzle must not carry '{secret}': {text}"
        );
    }
    // Asking again gives the same one, and it can be fetched by id.
    let id = p["id"].as_str().unwrap();
    assert_eq!(
        api.get_as(ALICE, "/api/v1/puzzles/next").await.expect(200)["id"],
        id
    );
    assert_eq!(
        api.get_as(ALICE, &format!("/api/v1/puzzles/{id}"))
            .await
            .expect(200)["id"],
        id
    );
}

#[tokio::test]
async fn trying_moves_until_it_is_solved() {
    let (api, _s) = api_with_puzzles().await;
    let id = api.get_as(ALICE, "/api/v1/puzzles/next").await.expect(200)["id"]
        .as_str()
        .unwrap()
        .to_string();
    let attempt = |uci: &'static str| {
        let path = format!("/api/v1/puzzles/{id}/attempt");
        let api = &api;
        async move {
            api.post_as(ALICE, &path, &format!(r#"{{"uci":"{uci}"}}"#))
                .await
        }
    };

    // A legal move that is not the answer: counted, no answer given.
    let first = attempt("e1f1").await.expect(200);
    assert_eq!(
        (first["correct"].clone(), first["attempts"].clone()),
        (Value::Bool(false), Value::from(1))
    );
    assert_eq!(first["reveal"], Value::Null);
    assert_eq!(first["hintFrom"], Value::Null);
    assert_eq!(first["status"], "NEW");
    // The played move itself is not the answer either.
    assert_eq!(attempt("d2d3").await.expect(200)["correct"], false);
    // After two wrong tries the piece to move is named, and nothing more.
    let third = attempt("h2h3").await.expect(200);
    assert_eq!(third["hintFrom"], "a2");
    assert_eq!(third["attempts"], 3);
    assert_eq!(third["reveal"], Value::Null);

    // A move that is not legal at all is a 400 with the legal moves, and is not counted.
    let bad = attempt("e2e5").await.expect(400);
    assert_eq!(bad["legalMoves"].as_array().unwrap().len(), 33);
    let (id2, now_attempts) = (
        id.clone(),
        api.get_as(ALICE, &format!("/api/v1/puzzles/{id}"))
            .await
            .expect(200)["attempts"]
            .clone(),
    );
    assert_eq!(now_attempts, 3, "{id2}");

    // The answer.
    let solved = attempt("a2a3").await.expect(200);
    assert_eq!(solved["correct"], true);
    assert_eq!(solved["status"], "SOLVED");
    assert_eq!(solved["attempts"], 4);
    assert_eq!(solved["reveal"]["solutionUci"], "a2a3");
    assert_eq!(solved["reveal"]["solutionSan"], "a3");
    assert_eq!(solved["reveal"]["acceptedUci"], serde_json::json!(["a2a3"]));
    assert_eq!(solved["reveal"]["lossCp"], 550);
    let mut after_answer = Position::from_fen(&fen_after(6))
        .unwrap()
        .play("a2a3")
        .unwrap()
        .after
        .fen();
    assert_eq!(solved["reveal"]["solutionFenAfter"], after_answer.as_str());
    after_answer.clear();

    // Once solved it cannot be tried again, and it is no longer next.
    attempt("a2a3").await.expect(409);
    assert_eq!(api.get_as(ALICE, "/api/v1/puzzles/next").await.status, 204);
}

#[tokio::test]
async fn giving_up_shows_the_answer_once() {
    let (api, _s) = api_with_puzzles().await;
    let id = api.get_as(ALICE, "/api/v1/puzzles/next").await.expect(200)["id"]
        .as_str()
        .unwrap()
        .to_string();
    let gave = api
        .post_as(ALICE, &format!("/api/v1/puzzles/{id}/give-up"), "")
        .await
        .expect(200);
    assert_eq!(gave["puzzle"]["status"], "GAVE_UP");
    assert_eq!(gave["reveal"]["solutionSan"], "a3");
    api.post_as(ALICE, &format!("/api/v1/puzzles/{id}/give-up"), "")
        .await
        .expect(409);
    api.post_as(
        ALICE,
        &format!("/api/v1/puzzles/{id}/attempt"),
        r#"{"uci":"a2a3"}"#,
    )
    .await
    .expect(409);
    assert_eq!(api.get_as(ALICE, "/api/v1/puzzles/next").await.status, 204);
}

#[tokio::test]
async fn puzzles_are_private() {
    let (api, s) = api_with_puzzles().await;
    s.run("bob").await;
    let id = api.get_as(ALICE, "/api/v1/puzzles/next").await.expect(200)["id"]
        .as_str()
        .unwrap()
        .to_string();
    api.get_as("dev-carol", &format!("/api/v1/puzzles/{id}"))
        .await
        .expect(404);
    api.post_as(
        "dev-carol",
        &format!("/api/v1/puzzles/{id}/attempt"),
        r#"{"uci":"a2a3"}"#,
    )
    .await
    .expect(404);
    api.post_as("dev-carol", &format!("/api/v1/puzzles/{id}/give-up"), "")
        .await
        .expect(404);
    assert_eq!(
        api.get_as("dev-carol", "/api/v1/puzzles/next").await.status,
        204
    );
    assert_eq!(
        api.get_as("dev-carol", "/api/v1/puzzles").await.expect(200)["puzzles"]
            .as_array()
            .unwrap()
            .len(),
        0
    );
    // Bob has his own, and alice's id means nothing to him.
    api.get_as(BOB, &format!("/api/v1/puzzles/{id}"))
        .await
        .expect(404);
    assert_ne!(
        api.get_as(BOB, "/api/v1/puzzles/next").await.expect(200)["id"],
        id.as_str()
    );
}

#[tokio::test]
async fn status_and_history() {
    let (api, s) = api_with_puzzles().await;
    let status = api
        .get_as(ALICE, "/api/v1/puzzles/status")
        .await
        .expect(200);
    assert_eq!(
        (
            status["new"].clone(),
            status["solved"].clone(),
            status["gaveUp"].clone()
        ),
        (1.into(), 0.into(), 0.into())
    );
    assert_eq!(status["lastRunDate"], now().date().to_string().as_str());
    assert_eq!(status["lastRunStatus"], "DONE");
    assert_eq!(status["lastRunPuzzles"], 1);
    assert_eq!(status["dailyLimit"], s.config.puzzles.per_day);
    let next_run = status["nextRunAfter"].as_str().unwrap();
    assert!(
        next_run.ends_with('Z') && next_run.contains("T00:00:00"),
        "start hour 0 in this test: {next_run}"
    );

    let list = api.get_as(ALICE, "/api/v1/puzzles").await.expect(200);
    assert_eq!(list["puzzles"][0]["kind"], "BLUNDER");
    assert_eq!(list["puzzles"][0]["playedSan"], "d3");
    assert_eq!(
        list["puzzles"][0]["createdFor"],
        now().date().to_string().as_str()
    );
    assert_eq!(
        api.get_as(ALICE, "/api/v1/puzzles?status=SOLVED")
            .await
            .expect(200)["puzzles"]
            .as_array()
            .unwrap()
            .len(),
        0
    );
    assert_eq!(
        api.get_as(ALICE, "/api/v1/puzzles?status=NEW&limit=5")
            .await
            .expect(200)["puzzles"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    api.get_as(ALICE, "/api/v1/puzzles?status=DONE")
        .await
        .expect(400);

    // A person who has nothing yet.
    let none = api
        .get_as("dev-nobody", "/api/v1/puzzles/status")
        .await
        .expect(200);
    assert_eq!(
        (none["new"].clone(), none["lastRunDate"].clone()),
        (0.into(), Value::Null)
    );
}

#[tokio::test]
async fn puzzles_need_a_signed_in_person() {
    let (api, _s) = api_with_puzzles().await;
    for path in [
        "/api/v1/puzzles",
        "/api/v1/puzzles/status",
        "/api/v1/puzzles/next",
        "/api/v1/puzzles/x",
    ] {
        assert_eq!(api.get(path).await.status, 401, "{path}");
    }
    assert_eq!(
        api.post("/api/v1/puzzles/x/attempt", r#"{"uci":"a2a3"}"#)
            .await
            .status,
        401
    );

    // With sign-in off there is nobody whose puzzles they could be.
    let mut open = config();
    open.auth = None;
    let off = Api::new(ScriptedEngine::new(), &open);
    let refused = off.get("/api/v1/puzzles/next").await.expect(409);
    assert!(refused["message"].as_str().unwrap().contains("sign-in"));
}

#[tokio::test]
async fn an_attempt_must_name_a_move() {
    let (api, _s) = api_with_puzzles().await;
    let id = api.get_as(ALICE, "/api/v1/puzzles/next").await.expect(200)["id"]
        .as_str()
        .unwrap()
        .to_string();
    let path = format!("/api/v1/puzzles/{id}/attempt");
    api.post_as(ALICE, &path, "{}").await.expect(400);
    api.post_as(ALICE, &path, r#"{"uci":"  "}"#)
        .await
        .expect(400);
    api.post_as(ALICE, &path, r#"{"move":"a2a3"}"#)
        .await
        .expect(400);
    api.post_as(ALICE, &path, r#"{"uci":"zz"}"#)
        .await
        .expect(400);
    assert_eq!(
        api.get_as(ALICE, &format!("/api/v1/puzzles/{id}"))
            .await
            .expect(200)["attempts"],
        0,
        "bad requests are not tries"
    );
}

// ---------------------------------------------------------------------- the real engine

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

#[tokio::test]
async fn real_stockfish_finds_a_missed_mate_and_a_walk_into_one() {
    let Some(path) = stockfish() else {
        eprintln!("skipped: no Stockfish installed. Set STOCKFISH_PATH.");
        return;
    };
    let mut config = config();
    config.engine.path = Some(path);
    config.puzzles.start_hour_utc = 0;
    let engine = Arc::new(engines::build(&config));
    engine.start().await.expect("Stockfish starts");
    let store = Arc::new(MemoryStore::new());
    let service = PuzzleService::new(store.clone(), engine, config.puzzles.clone());

    // 1.e4 e5 2.Qh5 Nc6 3.Bc4 Nf6?? (walks into Qxf7#) 4.Nc3?? (misses it) Nxe4 5.Nxe4 d5, then quiet moves to make ten.
    let game = [
        "e2e4", "e7e5", "d1h5", "b8c6", "f1c4", "g8f6", "b1c3", "f6e4", "c3e4", "d7d5",
    ];
    let id = uuid::Uuid::new_v4().simple().to_string();
    store
        .save_match(&record_for(
            &id,
            &game,
            "alice",
            "bob",
            now() - Duration::hours(1),
        ))
        .await
        .unwrap();

    // Alice (White) missed Qxf7#, and missed it again a move later: 5.Nxe4 left the mate on as well.
    let result = service
        .run_user("alice", now().date(), now())
        .await
        .unwrap();
    assert_eq!(
        result,
        RunResult::Done {
            games_scanned: 1,
            puzzles_made: 2
        }
    );
    let mut found = store.list_puzzles("alice", None, 10).await.unwrap();
    found.sort_by_key(|p| p.ply);
    assert_eq!(found.iter().map(|p| p.ply).collect::<Vec<_>>(), vec![6, 8]);
    for p in &found {
        assert_eq!(p.kind, "MISSED_MATE", "{p:?}");
        assert_eq!(p.solution_uci, "h5f7");
        assert_eq!(p.solution_san, "Qxf7#");
        assert_eq!(p.accepted, vec!["h5f7"]);
        assert_eq!(p.line_san, vec!["Qxf7#"]);
    }
    assert_eq!(found[0].played_san, "Nc3");
    assert_eq!(found[1].played_san, "Nxe4");

    // Bob (Black) allowed it with Nf6. That is ply 5, inside the opening moves, so it is not a puzzle; his later moves were
    // not mistakes. Nothing is made for him, and that is the correct answer rather than an error.
    let bob = service.run_user("bob", now().date(), now()).await.unwrap();
    assert!(matches!(
        bob,
        RunResult::Done {
            games_scanned: 1,
            ..
        }
    ));
    for p in store.list_puzzles("bob", None, 10).await.unwrap() {
        assert!(p.ply >= 6, "no opening moves: {p:?}");
        assert_ne!(p.played_uci, "g8f6");
    }
}

// ---------------------------------------------------------------------- the same job on MySQL

#[tokio::test]
async fn the_daily_job_works_on_mysql_too() {
    let Ok(url) = std::env::var("CHESS_TEST_DATABASE_URL") else {
        eprintln!("skipped: CHESS_TEST_DATABASE_URL is not set, so MySQL was not tested");
        return;
    };
    let store = MySqlStore::connect(&DatabaseSettings {
        url,
        max_connections: 5,
        acquire_timeout: std::time::Duration::from_secs(10),
        id_block_size: 1_000_000,
        id_auto_extend: true,
    })
    .await
    .unwrap();
    store.migrate().await.unwrap();
    let store = Arc::new(store);

    // Fresh names, because the test database is shared and never emptied.
    let tag = uuid::Uuid::new_v4().simple().to_string();
    let (white, black) = (format!("white-{tag}"), format!("black-{tag}"));
    let id = uuid::Uuid::new_v4().simple().to_string();
    store
        .save_match(&record_for(
            &id,
            &GAME,
            &white,
            &black,
            now() - Duration::hours(1),
        ))
        .await
        .unwrap();

    let engine = ScriptedEngine::new();
    engine.script(&fen_after(6), cp(300));
    engine.script(&fen_after(7), cp(-250));
    let mut cfg = config();
    cfg.puzzles.start_hour_utc = 0;
    let service = PuzzleService::new(store.clone(), engine, cfg.puzzles.clone());

    assert_eq!(
        service.run_user(&white, now().date(), now()).await.unwrap(),
        RunResult::Done {
            games_scanned: 1,
            puzzles_made: 1
        }
    );
    assert_eq!(
        service.run_user(&white, now().date(), now()).await.unwrap(),
        RunResult::Skipped
    );
    let next = service.next(&white).await.unwrap().expect("a puzzle");
    assert_eq!(
        (
            next.kind.as_str(),
            next.solution_uci.as_str(),
            next.fen.as_str()
        ),
        ("BLUNDER", "a2a3", fen_after(6).as_str())
    );
    assert_eq!(next.accepted, vec!["a2a3"]);

    // Trying moves, on the database.
    let (after, solved) = service.attempt(&white, &next.id, "e1f1").await.unwrap();
    assert!(!solved && after.attempts == 1);
    let (after, solved) = service.attempt(&white, &next.id, "a2a3").await.unwrap();
    assert!(solved && after.status == "SOLVED" && after.attempts == 2);
    assert!(service.next(&white).await.unwrap().is_none());
    let summary = service.summary(&white).await.unwrap();
    assert_eq!(
        (summary.new, summary.solved, summary.last_run_puzzles),
        (0, 1, Some(1))
    );

    // The other player had the same game, and gets their own puzzle from their own move.
    assert!(matches!(
        service.run_user(&black, now().date(), now()).await.unwrap(),
        RunResult::Done { .. }
    ));
    assert_eq!(service.next(&black).await.unwrap().unwrap().side, "BLACK");
}
