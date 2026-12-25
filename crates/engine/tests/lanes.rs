//! Lanes, the queue-wait cap, cancellation and the Threads/Hash options, with shell scripts standing in for Stockfish.
//! Most of this is ported from the Java `EngineLanesTest`. The cancellation tests are new.

mod common;

use std::sync::Arc;
use std::time::{Duration, Instant};

use chess_core::START_FEN;
use common::{engine_at, fake_engine, logging_engine};
use engine::{
    ChessEngine, EngineError, EngineLanes, EngineSettings, EngineStatus, Lane, PositionSpec,
    SearchLimit, SearchRequest, StockfishEngine,
};

fn play_move() -> SearchRequest {
    SearchRequest::new(
        PositionSpec::fen(START_FEN),
        10,
        1,
        SearchLimit::MoveTimeMillis(500),
        Lane::Play,
    )
    .unwrap()
}

fn deep_analysis() -> SearchRequest {
    SearchRequest::new(
        PositionSpec::fen(START_FEN),
        20,
        1,
        SearchLimit::Depth(20),
        Lane::Analysis,
    )
    .unwrap()
}

fn best(result: &engine::SearchResult) -> &str {
    result.best_move_uci.as_deref().expect("a best move")
}

fn ms(since: Instant) -> u128 {
    since.elapsed().as_millis()
}

#[tokio::test]
async fn a_move_on_the_play_lane_does_not_wait_for_an_analysis_on_the_analysis_lane() {
    let fast_dir = tempfile::tempdir().unwrap();
    let slow_dir = tempfile::tempdir().unwrap();
    let fast = StockfishEngine::new(
        EngineSettings::new(Some(fake_engine(fast_dir.path(), "echo 'bestmove a2a3'")))
            .named("play"),
    );
    let slow = StockfishEngine::new(
        EngineSettings::new(Some(fake_engine(
            slow_dir.path(),
            "sleep 2; echo 'bestmove e2e4'",
        )))
        .named("analysis"),
    );
    let lanes = Arc::new(EngineLanes::new(fast, slow, None));
    lanes.start().await.unwrap();

    let analysis = {
        let lanes = lanes.clone();
        tokio::spawn(async move { lanes.search(deep_analysis()).await })
    };
    tokio::time::sleep(Duration::from_millis(300)).await;

    let begin = Instant::now();
    let moved = lanes.search(play_move()).await.unwrap();
    assert_eq!(best(&moved), "a2a3", "answered by the play engine");
    assert!(
        ms(begin) < 1_000,
        "did not wait for the 2 s analysis: {} ms",
        ms(begin)
    );
    assert!(
        lanes.status().await.is_up(),
        "a running analysis is not a problem"
    );

    assert_eq!(
        best(&analysis.await.unwrap().unwrap()),
        "e2e4",
        "answered by the analysis engine"
    );
    lanes.close().await;
}

#[tokio::test]
async fn review_searches_have_their_own_process_when_one_is_given() {
    let (a, b, c) = (
        tempfile::tempdir().unwrap(),
        tempfile::tempdir().unwrap(),
        tempfile::tempdir().unwrap(),
    );
    let make = |dir: &tempfile::TempDir, answer: &str, name: &str| {
        StockfishEngine::new(
            EngineSettings::new(Some(fake_engine(
                dir.path(),
                &format!("echo 'bestmove {answer}'"),
            )))
            .named(name),
        )
    };
    let lanes = EngineLanes::new(
        make(&a, "a2a3", "play"),
        make(&b, "b2b3", "analysis"),
        Some(make(&c, "c2c3", "review")),
    );
    let review = SearchRequest::new(
        PositionSpec::fen(START_FEN),
        20,
        1,
        SearchLimit::Depth(10),
        Lane::Review,
    )
    .unwrap();
    assert_eq!(best(&lanes.search(play_move()).await.unwrap()), "a2a3");
    assert_eq!(best(&lanes.search(deep_analysis()).await.unwrap()), "b2b3");
    assert_eq!(best(&lanes.search(review).await.unwrap()), "c2c3");
    lanes.close().await;
}

#[tokio::test]
async fn a_search_that_waits_past_the_cap_is_rejected_and_never_runs() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("received.txt");
    let settings = EngineSettings::new(Some(logging_engine(
        dir.path(),
        "sleep 1; echo 'bestmove e2e4'",
        &log,
    )))
    .named("analysis")
    .with_max_queue_wait(Duration::from_millis(300));
    let engine = Arc::new(StockfishEngine::new(settings));
    engine.start().await.unwrap();

    let first = {
        let engine = engine.clone();
        tokio::spawn(async move { engine.search(deep_analysis()).await })
    };
    tokio::time::sleep(Duration::from_millis(200)).await;

    let begin = Instant::now();
    match engine.search(deep_analysis()).await.unwrap_err() {
        EngineError::Busy {
            message,
            retry_after_secs,
        } => {
            assert_eq!(retry_after_secs, 5);
            assert!(
                message.contains("busy") && message.contains("analysis"),
                "{message}"
            );
        }
        other => panic!("expected Busy, got {other:?}"),
    }
    let waited = ms(begin);
    assert!(
        (250..800).contains(&waited),
        "gave up at about the cap, not after the 1 s search: {waited} ms"
    );

    first.await.unwrap().unwrap();
    // The rejected search was cancelled, so the engine is free at once. A search that had quietly run anyway
    // would still be holding it for another second.
    let begin = Instant::now();
    assert_eq!(best(&engine.search(deep_analysis()).await.unwrap()), "e2e4");
    assert!(
        ms(begin) < 1_700,
        "only its own 1 s search: {} ms",
        ms(begin)
    );
    assert!(!engine.has_pending_searches());

    let received = std::fs::read_to_string(&log).unwrap();
    let goes = received.lines().filter(|l| l.starts_with("go")).count();
    assert_eq!(
        goes, 2,
        "the rejected search never reached Stockfish:\n{received}"
    );
    engine.close().await;
}

#[tokio::test]
async fn without_a_cap_a_search_waits_as_long_as_it_takes() {
    let dir = tempfile::tempdir().unwrap();
    let engine = Arc::new(engine_at(&fake_engine(
        dir.path(),
        "sleep 1; echo 'bestmove e2e4'",
    )));
    engine.start().await.unwrap();
    let first = {
        let engine = engine.clone();
        tokio::spawn(async move { engine.search(deep_analysis()).await })
    };
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(best(&engine.search(deep_analysis()).await.unwrap()), "e2e4");
    first.await.unwrap().unwrap();
    engine.close().await;
}

#[tokio::test]
async fn threads_and_hash_are_sent_to_the_engine() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("received.txt");
    let settings = EngineSettings::new(Some(logging_engine(
        dir.path(),
        "echo 'bestmove e2e4'",
        &log,
    )))
    .with_resources(3, 64);
    let engine = StockfishEngine::new(settings);
    engine.start().await.unwrap();
    engine.close().await;
    let received: Vec<String> = std::fs::read_to_string(&log)
        .unwrap()
        .lines()
        .map(String::from)
        .collect();
    assert!(
        received.contains(&"setoption name Threads value 3".to_string()),
        "{received:?}"
    );
    assert!(
        received.contains(&"setoption name Hash value 64".to_string()),
        "{received:?}"
    );
}

#[tokio::test]
async fn zero_threads_and_hash_leave_stockfishs_defaults() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("received.txt");
    let engine = StockfishEngine::new(EngineSettings::new(Some(logging_engine(
        dir.path(),
        "echo 'bestmove e2e4'",
        &log,
    ))));
    engine.start().await.unwrap();
    engine.close().await;
    let received = std::fs::read_to_string(&log).unwrap();
    assert!(
        !received.contains("setoption name Threads") && !received.contains("setoption name Hash"),
        "{received}"
    );
}

#[tokio::test]
async fn if_either_lane_is_down_the_health_status_is_down() {
    let dir = tempfile::tempdir().unwrap();
    let good = StockfishEngine::new(
        EngineSettings::new(Some(fake_engine(dir.path(), "echo 'bestmove e2e4'"))).named("play"),
    );
    let bad = StockfishEngine::new(
        EngineSettings::new(Some("/definitely/not/here/stockfish".into())).named("analysis"),
    );
    let lanes = EngineLanes::new(good, bad, None);
    assert!(lanes.start().await.is_err());
    match lanes.status().await {
        EngineStatus::Down { message } => assert!(message.contains("analysis engine"), "{message}"),
        other => panic!("expected Down, got {other:?}"),
    }
    // the healthy lane still answers
    assert_eq!(best(&lanes.search(play_move()).await.unwrap()), "e2e4");
    lanes.close().await;
}

// ---------------------------------------------------------------------- cancellation (new in the Rust version)

#[tokio::test]
async fn a_caller_that_goes_away_before_its_turn_takes_its_search_with_it() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("received.txt");
    let engine = Arc::new(StockfishEngine::new(EngineSettings::new(Some(
        logging_engine(dir.path(), "sleep 1; echo 'bestmove e2e4'", &log),
    ))));
    engine.start().await.unwrap();
    let first = {
        let engine = engine.clone();
        tokio::spawn(async move { engine.search(deep_analysis()).await })
    };
    tokio::time::sleep(Duration::from_millis(200)).await;

    // This caller gives up after 100 ms, long before the first search finishes.
    let gave_up =
        tokio::time::timeout(Duration::from_millis(100), engine.search(deep_analysis())).await;
    assert!(gave_up.is_err(), "it should still have been waiting");

    first.await.unwrap().unwrap();
    let begin = Instant::now();
    engine.search(deep_analysis()).await.unwrap();
    assert!(
        ms(begin) < 1_700,
        "no time was spent on the abandoned search: {} ms",
        ms(begin)
    );
    let received = std::fs::read_to_string(&log).unwrap();
    assert_eq!(
        received.lines().filter(|l| l.starts_with("go")).count(),
        2,
        "{received}"
    );
    engine.close().await;
}

#[tokio::test]
async fn a_caller_that_goes_away_mid_search_stops_the_engine_and_frees_it() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("received.txt");
    let flag = dir.path().join("first-go-seen");
    // The first `go` never answers by itself: it waits for `stop`. Later ones answer at once.
    // (The inner `read` swallows the stop line before the script's own logging sees it, so it logs it itself.)
    let on_go = format!(
        "if [ -f '{f}' ]; then echo 'bestmove e2e4'; else touch '{f}'; \
         echo 'info depth 2 multipv 1 score cp 5 pv e2e4'; read -r next; echo \"$next\" >> '{l}'; echo 'bestmove e2e4'; fi",
        f = flag.display(),
        l = log.display()
    );
    let engine = Arc::new(StockfishEngine::new(EngineSettings::new(Some(
        logging_engine(dir.path(), &on_go, &log),
    ))));
    engine.start().await.unwrap();

    let abandoned = {
        let engine = engine.clone();
        tokio::spawn(async move { engine.search(deep_analysis()).await })
    };
    tokio::time::sleep(Duration::from_millis(400)).await; // it is now running and waiting for `stop`
    abandoned.abort(); // the caller goes away, as when a browser tab closes
    let _ = abandoned.await;

    let begin = Instant::now();
    let next = engine.search(deep_analysis()).await.unwrap();
    assert_eq!(best(&next), "e2e4");
    assert!(
        ms(begin) < 2_000,
        "the engine was freed by `stop`, not by the 120 s timeout: {} ms",
        ms(begin)
    );
    let received = std::fs::read_to_string(&log).unwrap();
    assert!(
        received.lines().any(|l| l == "stop"),
        "Stockfish was told to stop:\n{received}"
    );
    engine.close().await;
}
