//! The three Stockfish processes: one for moves, one for analysis, one for the automatic review of every move.

use std::time::Duration;

use engine::{EngineLanes, EngineSettings, StockfishEngine};

use crate::config::Config;

/// Builds the engines from the configuration. They are not started: call [`EngineLanes::start`] to start them now, or
/// let the first search do it. Must be called inside a Tokio runtime.
pub fn build(config: &Config) -> EngineLanes {
    let e = &config.engine;
    let base = EngineSettings::new(e.path.clone())
        .with_search_timeout(Duration::from_secs(e.search_timeout_seconds));
    let cores = std::thread::available_parallelism().map_or(1, |n| n.get() as u32);
    let analysis_threads = e.analysis_threads.clamp(1, cores);

    let play = base
        .clone()
        .named("play")
        .with_max_queue_wait(Duration::from_secs(e.play_queue_wait_seconds))
        .with_resources(1, e.play_hash_mb);
    let analysis = base
        .clone()
        .named("analysis")
        .with_max_queue_wait(Duration::from_secs(e.analysis_queue_wait_seconds))
        .with_resources(analysis_threads, e.analysis_hash_mb);
    let review = base
        .named("review")
        .with_max_queue_wait(Duration::from_secs(e.review_queue_wait_seconds))
        .with_resources(1, e.review_hash_mb);

    EngineLanes::new(
        StockfishEngine::new(play),
        StockfishEngine::new(analysis),
        Some(StockfishEngine::new(review)),
    )
}
