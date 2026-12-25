//! Needs a real Stockfish. Each test is skipped (and says so) when none is installed.
//! Ported from the Java `StockfishEngineRealTest`.

mod common;

use std::sync::Arc;

use chess_core::{Position, START_FEN};
use common::{engine_at, real_stockfish};
use engine::{
    ChessEngine, EngineStatus, Lane, PositionSpec, SearchLimit, SearchRequest, StockfishEngine,
};

async fn engine() -> Option<StockfishEngine> {
    let Some(path) = real_stockfish() else {
        eprintln!("skipped: no Stockfish installed");
        return None;
    };
    let engine = engine_at(&path);
    engine.start().await.expect("Stockfish starts");
    Some(engine)
}

#[tokio::test]
async fn status_is_up_after_isready() {
    let Some(engine) = engine().await else { return };
    match engine.status().await {
        EngineStatus::Up { name } => assert!(name.to_lowercase().contains("stockfish"), "{name}"),
        other => panic!("expected Up, got {other:?}"),
    }
    engine.close().await;
}

#[tokio::test]
async fn analysis_of_the_start_position_returns_san_and_a_score() {
    let Some(engine) = engine().await else { return };
    let result = engine.analyse(START_FEN, 10, 1).await.unwrap();
    assert_eq!(result.lines.len(), 1);
    let line = &result.lines[0];
    assert!(!line.san.is_empty());
    let openings = [
        "e4", "d4", "Nf3", "c4", "Nc3", "g3", "b3", "e3", "f4", "a3", "h3", "b4", "g4", "d3", "c3",
        "a4", "h4", "f3", "Na3", "Nh3",
    ];
    assert!(openings.contains(&line.san[0].as_str()), "{}", line.san[0]);
    assert_eq!(line.uci.len(), line.san.len());
    assert!((-150..=150).contains(&line.score.cp().expect("a centipawn score")));
    assert!(line.depth >= 10);
    let best = result.best_move_uci.expect("a best move");
    assert!(Position::start().legal_moves().unwrap().contains(&best));
    engine.close().await;
}

#[tokio::test]
async fn multipv_returns_distinct_ranked_lines() {
    let Some(engine) = engine().await else { return };
    let result = engine.analyse(START_FEN, 8, 3).await.unwrap();
    let ranks: Vec<u32> = result.lines.iter().map(|l| l.multipv).collect();
    assert_eq!(ranks, [1, 2, 3]);
    let mut firsts: Vec<&str> = result.lines.iter().map(|l| l.uci[0].as_str()).collect();
    firsts.sort();
    firsts.dedup();
    assert_eq!(firsts.len(), 3, "three different first moves");
    engine.close().await;
}

#[tokio::test]
async fn scores_are_from_whites_point_of_view() {
    let Some(engine) = engine().await else { return };
    // Black to move, but White is a queen up: the score must still be strongly positive.
    let result = engine
        .analyse("4k3/8/8/8/8/8/PPP5/3QK3 b - - 0 1", 8, 1)
        .await
        .unwrap();
    assert!(result.lines[0].score.cp().expect("cp") > 300);
    engine.close().await;
}

#[tokio::test]
async fn mate_is_reported_as_mate_in_n() {
    let Some(engine) = engine().await else { return };
    // White to move, Qh5xf7 is mate in 1.
    let result = engine
        .analyse(
            "r1bqkb1r/pppp1ppp/2n2n2/4p2Q/2B1P3/8/PPPP1PPP/RNB1K1NR w KQkq - 4 4",
            8,
            1,
        )
        .await
        .unwrap();
    let line = &result.lines[0];
    assert_eq!(line.score.mate(), Some(1));
    assert_eq!(line.score.cp(), None);
    assert_eq!(line.san[0], "Qxf7#");
    engine.close().await;
}

#[tokio::test]
async fn black_to_move_mate_is_negative_for_white() {
    let Some(engine) = engine().await else { return };
    // Black to move and mates in 1 with Qh4#.
    let result = engine
        .analyse(
            "rnbqkbnr/pppp1ppp/8/4p3/6P1/5P2/PPPPP2P/RNBQKBNR b KQkq - 0 2",
            8,
            1,
        )
        .await
        .unwrap();
    assert_eq!(result.lines[0].score.mate(), Some(-1));
    engine.close().await;
}

#[tokio::test]
async fn best_move_at_move_time_is_legal_at_every_skill() {
    let Some(engine) = engine().await else { return };
    let after_e4 = Position::start().play("e2e4").unwrap().after;
    for skill in [0u8, 10, 20] {
        let request = SearchRequest::new(
            PositionSpec::from(START_FEN, vec!["e2e4".into()]),
            skill,
            1,
            SearchLimit::MoveTimeMillis(100),
            Lane::Play,
        )
        .unwrap();
        let result = engine.search(request).await.unwrap();
        let best = result.best_move_uci.expect("a best move");
        assert!(
            after_e4.legal_moves().unwrap().contains(&best),
            "skill {skill}: {best}"
        );
    }
    engine.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_callers_are_queued_not_interleaved() {
    let Some(engine) = engine().await else { return };
    let engine = Arc::new(engine);
    let fens = [
        START_FEN,
        "4k3/8/8/8/8/8/PPP5/3QK3 b - - 0 1",
        "r1bqkb1r/pppp1ppp/2n2n2/4p2Q/2B1P3/8/PPPP1PPP/RNB1K1NR w KQkq - 4 4",
    ];
    let tasks: Vec<_> = (0..12)
        .map(|i| {
            let engine = engine.clone();
            let fen = fens[i % fens.len()];
            tokio::spawn(async move { (fen, engine.analyse(fen, 6, 1).await) })
        })
        .collect();
    for task in tasks {
        let (fen, result) = task.await.unwrap();
        let result = result.unwrap();
        let best = result.best_move_uci.expect("a best move");
        assert!(
            Position::from_fen(fen)
                .unwrap()
                .legal_moves()
                .unwrap()
                .contains(&best),
            "{fen}: {best}"
        );
        assert_eq!(result.lines.len(), 1);
    }
    engine.close().await;
}
