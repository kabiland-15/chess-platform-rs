//! The coach's worker from end to end, with a stand-in engine and the in-memory store: finding games, queueing them once,
//! analysing them, resuming after the engine fails, giving up on a game that keeps failing, and skipping one that cannot be read.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use chess_server::coach::{
    ANALYSIS_VERSION, CoachStore, EvalError, EvalSource, PlyEval, RunOutcome, Worker, WorkerConfig,
};
use chess_server::store::*;
use chrono::{Duration, NaiveDate, NaiveDateTime};

const START: &str = "rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1";
const OPENING: [&str; 12] = [
    "e2e4", "e7e5", "g1f3", "b8c6", "f1c4", "g8f6", "d2d3", "f8c5", "c2c3", "d7d6", "b1d2", "a7a6",
];

fn t0() -> NaiveDateTime {
    NaiveDate::from_ymd_opt(2030, 6, 15)
        .unwrap()
        .and_hms_opt(12, 0, 0)
        .unwrap()
}

/// An engine that says "equal" everywhere, and can be made to fail.
struct Engine {
    searches: AtomicUsize,
    /// Fail every search from this many searches on (0 = never).
    fail_from: AtomicUsize,
    down: AtomicBool,
    poison: Mutex<Option<String>>,
}

impl Engine {
    fn new() -> Arc<Engine> {
        Arc::new(Engine {
            searches: AtomicUsize::new(0),
            fail_from: AtomicUsize::new(0),
            down: AtomicBool::new(false),
            poison: Mutex::new(None),
        })
    }
}

#[async_trait]
impl EvalSource for Engine {
    async fn evaluate(&self, fen: &str, depth: u32) -> Result<PlyEval, EvalError> {
        if self.down.load(Ordering::SeqCst) {
            return Err(EvalError::Unavailable("not running".into()));
        }
        if let Some(p) = &*self.poison.lock().unwrap()
            && fen.starts_with(p.as_str())
        {
            return Err(EvalError::Unavailable("it crashed on this position".into()));
        }
        let n = self.searches.fetch_add(1, Ordering::SeqCst) + 1;
        let from = self.fail_from.load(Ordering::SeqCst);
        if from != 0 && n >= from {
            self.down.store(true, Ordering::SeqCst);
            return Err(EvalError::Unavailable("it stopped".into()));
        }
        Ok(PlyEval {
            value: 0,
            best: None,
            depth,
        })
    }

    fn name(&self) -> String {
        "stand-in".into()
    }
}

fn a_match(id: &str, moves: &[&str], finished: NaiveDateTime) -> MatchRecord {
    MatchRecord {
        id: id.into(),
        instance: "t1".into(),
        status: "FINISHED".into(),
        initial_ms: None,
        increment_ms: None,
        white: Some(SeatRec {
            subject: "alice".into(),
            name: "Alice".into(),
        }),
        black: Some(SeatRec {
            subject: "bob".into(),
            name: "Bob".into(),
        }),
        start_fen: START.into(),
        moves: moves
            .iter()
            .enumerate()
            .map(|(i, u)| MoveRec {
                uci: u.to_string(),
                san: String::new(),
                class: None,
                think_ms: Some(1000 * (i as u32 + 1)),
            })
            .collect(),
        result: None,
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

struct Rig {
    store: Arc<MemoryStore>,
    engine: Arc<Engine>,
    worker: Worker,
    clock: Arc<Mutex<NaiveDateTime>>,
}

fn rig() -> Rig {
    let store = Arc::new(MemoryStore::new());
    let engine = Engine::new();
    let clock = Arc::new(Mutex::new(t0()));
    let c = clock.clone();
    let worker = Worker::new("w1", store.clone(), engine.clone(), WorkerConfig::default())
        .with_clock(Arc::new(move || *c.lock().unwrap()));
    Rig {
        store,
        engine,
        worker,
        clock,
    }
}

impl Rig {
    fn advance(&self, by: Duration) {
        *self.clock.lock().unwrap() += by;
    }
    async fn add_match(&self, id: &str, moves: &[&str], finished_ago: Duration) {
        self.store
            .save_match(&a_match(id, moves, t0() - finished_ago))
            .await
            .unwrap();
    }
    async fn analysis(&self, id: &str) -> Option<chess_server::coach::AnalysisRecord> {
        self.store
            .load_analysis("MATCH", id, ANALYSIS_VERSION)
            .await
            .unwrap()
    }
}

#[tokio::test]
async fn a_finished_game_is_found_queued_once_analysed_and_not_done_again() {
    let r = rig();
    r.add_match("m1", &OPENING, Duration::hours(3)).await;
    assert_eq!(r.worker.discover().await.unwrap(), 1);
    assert_eq!(
        r.worker.discover().await.unwrap(),
        0,
        "the same game is not queued twice"
    );

    let done = r.worker.run_one().await.unwrap();
    assert_eq!(
        done,
        RunOutcome::Analysed {
            kind: "MATCH".into(),
            id: "m1".into()
        }
    );
    assert_eq!(
        r.engine.searches.load(Ordering::SeqCst),
        13,
        "one search per position"
    );

    let a = r.analysis("m1").await.expect("the result is kept");
    assert_eq!(
        (a.status.as_str(), a.evals.len(), a.plies),
        ("DONE", 13, 12)
    );
    assert_eq!(a.engine, "stand-in");
    let summary = a.summary.expect("a summary");
    assert_eq!((summary.white.moves, summary.black.moves), (6, 6));
    assert_eq!(
        summary.white.timed_moves, 6,
        "the thinking times came through"
    );
    assert_eq!(
        summary.white.avg_think_ms,
        Some(6_000),
        "White's moves were the 1st, 3rd, ... 11th: 1+3+5+7+9+11 seconds, averaged"
    );

    assert_eq!(
        r.worker.discover().await.unwrap(),
        0,
        "an analysed game is not looked at again"
    );
    assert_eq!(r.worker.run_one().await.unwrap(), RunOutcome::Idle);
    assert_eq!(r.engine.searches.load(Ordering::SeqCst), 13);
}

#[tokio::test]
async fn games_that_are_not_worth_the_engine_are_left_alone() {
    let r = rig();
    r.add_match("recent", &OPENING, Duration::days(2)).await;
    r.add_match("old", &OPENING, Duration::days(40)).await;
    r.add_match("short", &OPENING[..4], Duration::days(1)).await;
    assert_eq!(
        r.worker.discover().await.unwrap(),
        1,
        "only the recent, long enough one"
    );
    assert!(
        matches!(r.worker.run_one().await.unwrap(), RunOutcome::Analysed { id, .. } if id == "recent")
    );
    assert!(r.analysis("old").await.is_none());
    assert!(r.analysis("short").await.is_none());
}

#[tokio::test]
async fn the_newest_game_is_analysed_first() {
    let r = rig();
    r.add_match("last-week", &OPENING, Duration::days(5)).await;
    r.add_match("just-now", &OPENING, Duration::minutes(10))
        .await;
    r.add_match("yesterday", &OPENING, Duration::days(1)).await;
    assert_eq!(r.worker.discover().await.unwrap(), 3);
    let mut order = Vec::new();
    while let RunOutcome::Analysed { id, .. } = r.worker.run_one().await.unwrap() {
        order.push(id);
    }
    assert_eq!(order, vec!["just-now", "yesterday", "last-week"]);
}

#[tokio::test]
async fn an_engine_that_stops_halfway_costs_only_the_rest_when_it_comes_back() {
    let r = rig();
    r.add_match("m1", &OPENING, Duration::hours(3)).await;
    r.worker.discover().await.unwrap();
    r.engine.fail_from.store(11, Ordering::SeqCst); // the 11th search fails; 10 got through, 8 of them checkpointed

    let first = r.worker.run_one().await.unwrap();
    assert!(
        matches!(
            first,
            RunOutcome::Retrying {
                engine_down: true,
                ..
            }
        ),
        "{first:?}"
    );
    assert!(
        r.analysis("m1").await.is_none(),
        "half a result is never stored as a result"
    );

    // Not due yet, and then the engine returns.
    assert_eq!(r.worker.run_one().await.unwrap(), RunOutcome::Idle);
    r.advance(Duration::minutes(5));
    r.engine.fail_from.store(0, Ordering::SeqCst);
    r.engine.down.store(false, Ordering::SeqCst);
    let before = r.engine.searches.load(Ordering::SeqCst);
    let second = r.worker.run_one().await.unwrap();
    assert!(matches!(second, RunOutcome::Analysed { .. }), "{second:?}");
    assert_eq!(
        r.engine.searches.load(Ordering::SeqCst) - before,
        13 - 8,
        "it carried on from the last checkpoint instead of starting again"
    );
    assert_eq!(r.analysis("m1").await.unwrap().evals.len(), 13);
}

#[tokio::test]
async fn a_game_the_engine_cannot_cope_with_is_given_up_on_but_an_engine_outage_never_is() {
    // The engine is down for a long time: the job is not blamed, however many times it is tried.
    let r = rig();
    r.add_match("m1", &OPENING, Duration::hours(3)).await;
    r.worker.discover().await.unwrap();
    r.engine.down.store(true, Ordering::SeqCst);
    for _ in 0..8 {
        let out = r.worker.run_one().await.unwrap();
        assert!(
            matches!(
                out,
                RunOutcome::Retrying {
                    engine_down: true,
                    ..
                }
            ),
            "{out:?}"
        );
        r.advance(Duration::hours(2));
    }
    r.engine.down.store(false, Ordering::SeqCst);
    assert!(
        matches!(
            r.worker.run_one().await.unwrap(),
            RunOutcome::Analysed { .. }
        ),
        "still alive after eight failed turns"
    );

    // One position crashes the engine every time while the rest is fine: after five attempts the game is given up on.
    let r = rig();
    r.add_match("poison", &OPENING, Duration::hours(3)).await;
    r.worker.discover().await.unwrap();
    let after_e4 = chess_server::coach::analysis_positions(START, &["e2e4".to_string()])
        .pop()
        .unwrap();
    *r.engine.poison.lock().unwrap() = Some(after_e4.split(' ').next().unwrap().to_string());
    let mut outcomes = Vec::new();
    for _ in 0..7 {
        outcomes.push(r.worker.run_one().await.unwrap());
        r.advance(Duration::hours(2));
    }
    let retries = outcomes
        .iter()
        .filter(|o| {
            matches!(
                o,
                RunOutcome::Retrying {
                    engine_down: false,
                    ..
                }
            )
        })
        .count();
    let dead = outcomes
        .iter()
        .filter(|o| matches!(o, RunOutcome::Dead(_)))
        .count();
    assert_eq!(
        (retries, dead),
        (4, 1),
        "four tries that are put back, the fifth is the last: {outcomes:?}"
    );
    assert_eq!(
        outcomes.last(),
        Some(&RunOutcome::Idle),
        "and then there is nothing left to do"
    );
    assert!(r.analysis("poison").await.is_none());
    assert_eq!(
        r.worker.discover().await.unwrap(),
        0,
        "a game given up on is not queued again"
    );
    let now = *r.clock.lock().unwrap();
    let stats = r.store.queue_stats(now).await.unwrap();
    assert_eq!(stats.dead, 1);
}

#[tokio::test]
async fn a_game_that_cannot_be_replayed_is_skipped_with_a_reason_and_never_retried() {
    let r = rig();
    let mut bad = OPENING.to_vec();
    bad[3] = "e2e5";
    r.add_match("broken", &bad, Duration::hours(1)).await;
    r.worker.discover().await.unwrap();
    let out = r.worker.run_one().await.unwrap();
    assert!(
        matches!(&out, RunOutcome::Skipped(why) if why.contains("e2e5")),
        "{out:?}"
    );
    let a = r
        .analysis("broken")
        .await
        .expect("a skip is recorded so nobody asks again");
    assert_eq!(a.status, "SKIPPED");
    assert!(a.evals.is_empty());
    assert_eq!(r.engine.searches.load(Ordering::SeqCst), 0);
    assert_eq!(r.worker.discover().await.unwrap(), 0);
    assert_eq!(r.worker.run_one().await.unwrap(), RunOutcome::Idle);
}

#[tokio::test]
async fn a_long_queue_stops_new_games_being_added() {
    let store = Arc::new(MemoryStore::new());
    let config = WorkerConfig {
        max_backlog: 2,
        discover_batch: 1,
        ..WorkerConfig::default()
    };
    let worker = Worker::new("w1", store.clone(), Engine::new(), config).with_clock(Arc::new(t0));
    for i in 0..5 {
        store
            .save_match(&a_match(
                &format!("m{i}"),
                &OPENING,
                t0() - Duration::hours(i + 1),
            ))
            .await
            .unwrap();
    }
    assert_eq!(worker.discover().await.unwrap(), 1);
    assert_eq!(worker.discover().await.unwrap(), 1);
    assert_eq!(
        worker.discover().await.unwrap(),
        0,
        "two are waiting: enough for now"
    );
}
