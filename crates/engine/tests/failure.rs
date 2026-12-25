//! Ported from the Java `EngineFailureTest`. Uses shell scripts as stand-in engines, so no Stockfish is needed.

mod common;

use std::sync::Arc;
use std::time::Duration;

use chess_core::START_FEN;
use common::{engine_at, fake_engine};
use engine::{
    ChessEngine, EngineError, EngineSettings, EngineStatus, FIX_COMMAND, StockfishEngine,
};

#[tokio::test]
async fn missing_path_fails_with_the_exact_command_and_status_is_down() {
    let engine = StockfishEngine::new(EngineSettings::new(Some(String::new())));
    let error = engine.start().await.unwrap_err();
    assert_eq!(error, EngineError::NotConfigured);
    assert!(error.to_string().contains(FIX_COMMAND));
    assert!(
        error
            .to_string()
            .contains("export STOCKFISH_PATH=\"$(command -v stockfish)\"")
    );
    assert_eq!(
        engine.analyse(START_FEN, 5, 1).await.unwrap_err(),
        EngineError::NotConfigured
    );
    let status = engine.status().await;
    assert!(status.is_down());
    assert!(status.message().contains("STOCKFISH_PATH"));
    engine.close().await;
}

#[tokio::test]
async fn no_path_at_all_is_treated_as_not_configured() {
    let engine = StockfishEngine::new(EngineSettings::new(None));
    assert_eq!(
        engine.start().await.unwrap_err(),
        EngineError::NotConfigured
    );
}

#[tokio::test]
async fn a_path_that_does_not_exist_is_reported_with_the_fix() {
    let engine = engine_at("/definitely/not/here/stockfish");
    match engine.start().await.unwrap_err() {
        EngineError::Unavailable(message) => {
            assert!(
                message.contains("/definitely/not/here/stockfish"),
                "{message}"
            );
            assert!(message.contains(FIX_COMMAND), "{message}");
        }
        other => panic!("expected Unavailable, got {other:?}"),
    }
    assert!(engine.status().await.is_down());
}

#[tokio::test]
async fn a_program_that_is_not_stockfish_is_refused() {
    // `cat` never says uciok, and a script that does but has no Skill Level option is not Stockfish either.
    let dir = tempfile::tempdir().unwrap();
    let path = common::fake_engine(dir.path(), "echo 'bestmove e2e4'");
    let script = std::fs::read_to_string(&path)
        .unwrap()
        .replace("option name Skill Level", "option name Something Else");
    std::fs::write(&path, script).unwrap();
    let engine = engine_at(&path);
    match engine.start().await.unwrap_err() {
        EngineError::Unavailable(message) => {
            assert!(message.contains("so it is not Stockfish"), "{message}")
        }
        other => panic!("expected Unavailable, got {other:?}"),
    }
}

#[tokio::test]
async fn an_engine_that_dies_every_search_is_restarted_once_then_reported_unavailable() {
    let dir = tempfile::tempdir().unwrap();
    let engine = engine_at(&fake_engine(dir.path(), "exit 3"));
    engine.start().await.unwrap();
    match engine.analyse(START_FEN, 5, 1).await.unwrap_err() {
        EngineError::Unavailable(message) => {
            assert!(message.contains("twice in a row"), "{message}")
        }
        other => panic!("expected Unavailable, got {other:?}"),
    }
    engine.close().await;
}

#[tokio::test]
async fn an_engine_that_dies_once_is_restarted_and_the_request_still_succeeds() {
    let dir = tempfile::tempdir().unwrap();
    let marker = dir.path().join("died-once");
    let on_go = format!(
        "if [ ! -f '{m}' ]; then touch '{m}'; exit 3; fi; \
         echo 'info depth 1 seldepth 1 multipv 1 score cp 25 nodes 20 pv e2e4 e7e5'; echo 'bestmove e2e4'",
        m = marker.display()
    );
    let engine = engine_at(&fake_engine(dir.path(), &on_go));
    engine.start().await.unwrap();
    let result = engine.analyse(START_FEN, 5, 1).await.unwrap();
    assert!(marker.exists());
    assert_eq!(result.best_move_uci.as_deref(), Some("e2e4"));
    assert_eq!(result.lines[0].san, ["e4", "e5"]);
    assert_eq!(result.lines[0].score.cp(), Some(25));
    // and it keeps working afterwards
    assert_eq!(
        engine
            .analyse(START_FEN, 5, 1)
            .await
            .unwrap()
            .best_move_uci
            .as_deref(),
        Some("e2e4")
    );
    assert!(engine.status().await.is_up());
    engine.close().await;
}

#[tokio::test]
async fn a_black_to_move_centipawn_score_is_flipped_to_whites_view() {
    let dir = tempfile::tempdir().unwrap();
    let on_go = "echo 'info depth 4 multipv 1 score cp 80 pv e7e5'; echo 'info depth 4 multipv 2 score mate -2 pv d7d5'; echo 'bestmove e7e5'";
    let engine = engine_at(&fake_engine(dir.path(), on_go));
    let result = engine
        .analyse(
            "rnbqkbnr/pppppppp/8/8/4P3/8/PPPP1PPP/RNBQKBNR b KQkq e3 0 1",
            4,
            2,
        )
        .await
        .unwrap();
    assert_eq!(result.lines[0].score.cp(), Some(-80));
    assert_eq!(result.lines[1].score.mate(), Some(2));
    engine.close().await;
}

#[tokio::test]
async fn a_search_that_never_ends_is_stopped_and_partial_results_are_returned() {
    let dir = tempfile::tempdir().unwrap();
    // On go: print one line, then wait for the stop command before answering.
    let on_go =
        "echo 'info depth 3 multipv 1 score cp 10 pv e2e4'; read -r next; echo 'bestmove e2e4'";
    let mut settings = EngineSettings::new(Some(fake_engine(dir.path(), on_go)));
    settings.search_timeout = Duration::from_millis(300);
    settings.stop_grace = Duration::from_secs(2);
    let engine = StockfishEngine::new(settings);
    let result = engine.analyse(START_FEN, 25, 1).await.unwrap();
    assert_eq!(result.lines[0].depth, 3);
    assert_eq!(result.best_move_uci.as_deref(), Some("e2e4"));
    engine.close().await;
}

#[tokio::test]
async fn status_reports_busy_while_a_search_holds_the_queue() {
    let dir = tempfile::tempdir().unwrap();
    let mut settings = EngineSettings::new(Some(fake_engine(
        dir.path(),
        "sleep 3; echo 'bestmove e2e4'",
    )));
    settings.status_timeout = Duration::from_millis(300);
    let engine = Arc::new(StockfishEngine::new(settings));
    engine.start().await.unwrap();
    let busy = {
        let engine = engine.clone();
        tokio::spawn(async move { engine.analyse(START_FEN, 5, 1).await })
    };
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(matches!(engine.status().await, EngineStatus::Busy { .. }));
    busy.await.unwrap().unwrap();
    assert!(engine.status().await.is_up());
    engine.close().await;
}
