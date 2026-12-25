//! What happens when the server starts and while it runs: opening the database, bringing live matches back, and the
//! small background jobs that keep memory tidy.

use std::sync::Arc;
use std::time::Duration;

use coach::{CoachStore, Worker, WorkerConfig};
use engine::ChessEngine;

use crate::coach_engine::EngineEvals;
use crate::config::Config;
use crate::routes::AppState;
use crate::store::{DatabaseSettings, MemoryStore, MySqlStore, Store, StoreStatus};

/// The one store, seen through each of the things it does.
pub struct Stores {
    pub store: Arc<dyn Store>,
    pub coach: Arc<dyn CoachStore>,
    pub status: Arc<StoreStatus>,
}

/// Opens the store the configuration asks for. With a database URL: connects, and creates or updates the tables (unless
/// told not to). Without one: memory only.
pub async fn open_store(config: &Config) -> Result<Stores, String> {
    let Some(url) = config.database.url.clone() else {
        let memory = Arc::new(MemoryStore::new());
        return Ok(Stores {
            store: memory.clone(),
            coach: memory,
            status: Arc::new(StoreStatus::new("MEMORY")),
        });
    };
    let store = MySqlStore::connect(&DatabaseSettings {
        url,
        max_connections: config.database.max_connections,
        acquire_timeout: Duration::from_secs(config.database.acquire_timeout_seconds),
    })
    .await
    .map_err(|e| {
        format!(
            "Cannot use the database at {}: {e}. Check CHESS_DATABASE_URL, that MySQL is running, and that the user may \
             log in from this machine.",
            config.database.describe()
        )
    })?;
    if config.database.migrate {
        store.migrate().await.map_err(|e| e.to_string())?;
    }
    let store = Arc::new(store);
    Ok(Stores {
        store: store.clone(),
        coach: store,
        status: Arc::new(StoreStatus::new("MYSQL")),
    })
}

/// What the coach's worker does with the settings: depth and limits as configured, and the depth kept in a range the
/// engine can do.
pub fn worker_config(config: &Config) -> WorkerConfig {
    let c = &config.coach;
    WorkerConfig {
        depth: c.depth.clamp(1, 30),
        window_days: c.window_days.max(1),
        import_window_days: c.import_window_days.max(1),
        min_plies: c.min_plies,
        idle_minutes: crate::store::GAME_IDLE_MINUTES,
        discover_batch: c.batch.max(1),
        max_backlog: c.max_backlog.max(1),
        lease_seconds: c.lease_seconds.max(30),
        discover_every: Duration::from_secs(c.discover_seconds.max(1)),
        idle_pause: Duration::from_secs(c.idle_seconds.max(1)),
    }
}

/// A name for this worker that no other worker has: the machine, the process and a little randomness, so two workers on
/// one machine (or one that restarted) never mistake each other's jobs for their own.
pub fn worker_name(config: &Config) -> String {
    let nonce: u32 = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.subsec_nanos());
    format!("{}-{}-{:x}", config.instance_id, std::process::id(), nonce)
}

/// `chess-server worker`: analyses finished games until told to stop. It is the same program as the web server, started
/// a second time, so it reads the same settings and the same database and shares nothing else with it.
pub async fn run_coach_worker(
    config: &Config,
    coach: Arc<dyn CoachStore>,
    engine: Arc<dyn ChessEngine>,
    stop: tokio::sync::watch::Receiver<bool>,
) {
    let source = Arc::new(EngineEvals::new(engine, "stockfish"));
    let worker = Worker::new(worker_name(config), coach, source, worker_config(config));
    worker.run(stop).await;
}

/// `chess-server migrate`: creates or updates the tables and exits. For setups where the server's own database user is
/// not allowed to change the schema, or where several servers start together and one step should do it first.
pub async fn migrate_only(config: &Config) -> Result<(), String> {
    let Some(url) = config.database.url.clone() else {
        return Err("CHESS_DATABASE_URL is not set, so there is no database to migrate.".into());
    };
    let store = MySqlStore::connect(&DatabaseSettings {
        url,
        max_connections: 1,
        acquire_timeout: Duration::from_secs(config.database.acquire_timeout_seconds),
    })
    .await
    .map_err(|e| {
        format!(
            "Cannot use the database at {}: {e}",
            config.database.describe()
        )
    })?;
    store.migrate().await.map_err(|e| e.to_string())
}

/// Starts the jobs that run for as long as the server does:
///
/// * once a minute, forget games nobody has used for a while, and matches that ended a while ago. They stay in the
///   database and are read back when someone asks.
pub fn spawn_housekeeping(state: &AppState, config: &Config) {
    let games = state.games_repository.clone();
    let matches = state.matches.clone();
    let idle = (config.game_cache_idle_minutes.max(1) * 60) as i64;
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_secs(60));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        tick.tick().await;
        loop {
            tick.tick().await;
            let dropped_games = games.sweep(idle);
            let dropped_matches = matches.sweep(Duration::from_secs(600));
            if dropped_games + dropped_matches > 0 {
                logbook::job!(
                    info,
                    "housekeeping",
                    "dropped {dropped_games} idle games and {dropped_matches} ended matches from memory ({} games, {} matches still held)",
                    games.cached(),
                    matches.held()
                );
            }
        }
    });
}
