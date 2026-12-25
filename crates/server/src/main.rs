use std::process::ExitCode;
use std::sync::Arc;

use chess_server::auth::Auth;
use chess_server::config::AuthMode;
use chess_server::{AppState, Config, engines, logging, router, startup};
use iam_client::IntrospectMode;

/// Shown, loudly, when Stockfish cannot start. The server keeps running without an engine: `/api/v1/health` reports it
/// as down, and every call that needs it answers 503 with the same message.
const NO_ENGINE_BANNER: &str = "================================================================";

#[tokio::main]
async fn main() -> ExitCode {
    let mut config = match Config::from_env() {
        Ok(config) => config,
        Err(problem) => {
            eprintln!("{problem}");
            return ExitCode::from(2);
        }
    };
    // `chess-server migrate`: set up the database tables and stop.
    if std::env::args().nth(1).as_deref() == Some("migrate") {
        return match startup::migrate_only(&config).await {
            Ok(()) => {
                println!("The database tables are up to date.");
                ExitCode::SUCCESS
            }
            Err(problem) => {
                eprintln!("{problem}");
                ExitCode::from(1)
            }
        };
    }
    // `chess-server ids ...`: see or grow an account's id range.
    if std::env::args().nth(1).as_deref() == Some("ids") {
        let args: Vec<String> = std::env::args().skip(2).collect();
        return match startup::ids_command(&config, &args).await {
            Ok(report) => {
                println!("{report}");
                ExitCode::SUCCESS
            }
            Err(problem) => {
                eprintln!("{problem}");
                ExitCode::from(1)
            }
        };
    }
    // `chess-server worker`: the coach's second process. It needs no sign-in and listens on no port.
    if std::env::args().nth(1).as_deref() == Some("worker") {
        return run_worker(config).await;
    }
    // Refuses to start where the server would be open to other machines by accident.
    let auth_mode = match config.resolve_auth() {
        Ok(mode) => mode,
        Err(problem) => {
            eprintln!("{problem}");
            return ExitCode::from(2);
        }
    };
    config.auth = Some(auth_mode);
    // The real sign-in is built before anything starts, so a setting that cannot work stops the server with a message
    // instead of failing on the first request.
    let auth = match auth_mode {
        AuthMode::Iam => match Auth::iam(&config.iam, config.sign_in_url.clone()) {
            Ok(auth) => auth,
            Err(problem) => {
                eprintln!("{problem}");
                return ExitCode::from(2);
            }
        },
        other => Auth::for_mode(other, config.sign_in_url.clone()),
    };
    let _log_guard = match logging::init(&config) {
        Ok(guards) => guards,
        Err(e) => {
            eprintln!(
                "Cannot write the log files in {}: {e}",
                config.log_dir.display()
            );
            return ExitCode::from(2);
        }
    };

    match auth_mode {
        // What is logged: how people are checked, whom we trust and for whom. Never the API client's secret (only whether
        // there is one), and never a token.
        AuthMode::Iam => tracing::info!(
            "CHESS_AUTH=iam: tokens come from the IAM service at {issuer} and must be made for audience '{audience}'. \
             The web board signs in as client '{client}'. Every token is also checked with the IAM service: {live}.",
            issuer = auth
                .iam
                .as_ref()
                .map_or(config.iam.issuer.as_deref().unwrap_or("?"), |i| i
                    .issuer
                    .as_str()),
            audience = config.iam.audience,
            client = config.iam.client_id,
            live = if config.iam.introspect == IntrospectMode::Always {
                format!(
                    "yes, as API client '{}' (a yes is remembered for 30 seconds at most; while the IAM service cannot be reached, requests get 503)",
                    config.iam.api_client_id.as_deref().unwrap_or("?")
                )
            } else {
                "no (local checks only: works while the IAM service is down, but a revoked token works until it expires)".to_string()
            },
        ),
        AuthMode::Dev => tracing::warn!(
            "CHESS_AUTH=dev: sign-in is FAKE. The token 'dev-alice' is the person alice, so anyone can be anyone. \
             This is for building and testing on this machine only."
        ),
        AuthMode::Off if !config.listens_locally_only() => tracing::warn!(
            "CHESS_AUTH=off on {}: nobody signs in, and anyone who can reach this port can use every game.",
            config.bind_address
        ),
        AuthMode::Off => {}
    }

    let stores = match startup::open_store(&config).await {
        Ok(opened) => opened,
        Err(problem) => {
            tracing::error!("{problem}");
            eprintln!("{problem}");
            return ExitCode::from(1);
        }
    };
    let startup::Stores {
        store,
        coach,
        status: store_status,
    } = stores;
    tracing::info!("Database: MySQL at {}", config.database.describe());

    let engine = Arc::new(engines::build(&config));
    if let Err(e) = engine.start().await {
        tracing::error!(
            "\n{NO_ENGINE_BANNER}\nSTOCKFISH IS NOT AVAILABLE. Analysis and engine moves will fail.\n{e}\n{NO_ENGINE_BANNER}"
        );
    }

    let mut state = AppState::with_store(&config, engine.clone(), auth, store, store_status);
    // The coach's results are read from the database its worker writes to.
    state = state.with_coach(coach);
    match state.matches.recover().await {
        Ok(0) => {}
        Ok(n) => tracing::info!(
            "Brought back {n} live match(es) from the database. Their clocks start again from where they were, and each player has {} seconds to reconnect before the other may claim the win.",
            config.matches.abandon_grace_seconds
        ),
        Err(e) => tracing::error!("Could not bring back the live matches: {e}"),
    }
    startup::spawn_housekeeping(&state);
    chess_server::puzzles::spawn(state.puzzles.clone());
    let matches = state.matches.clone();
    let app = router(state, &config);
    let address = format!("{}:{}", config.bind_address, config.port);
    let listener = match tokio::net::TcpListener::bind(&address).await {
        Ok(listener) => listener,
        Err(e) => {
            tracing::error!("Cannot listen on {address}: {e}");
            return ExitCode::from(1);
        }
    };
    let log_dir = std::path::absolute(&config.log_dir).unwrap_or_else(|_| config.log_dir.clone());
    tracing::info!("Chess server listening on http://{address}");
    tracing::info!(
        "Log files in {dir}: chess-access.log (every API call and its time), chess-app.log, chess-jobs.log (puzzles, housekeeping, review passes), chess-engine.log (Stockfish searches). The console shows: {shown}.",
        dir = log_dir.display(),
        shown = if config.log_console.is_empty() {
            "nothing".to_string()
        } else {
            config
                .log_console
                .iter()
                .map(|c| c.file_stem())
                .collect::<Vec<_>>()
                .join(", ")
        }
    );

    let served = axum::serve(listener, app)
        .with_graceful_shutdown(shutdown())
        .await;
    // Hand the last changes of live matches to the database before the process ends.
    matches.flush().await;
    engine.close().await;
    match served {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            tracing::error!("The server stopped: {e}");
            ExitCode::from(1)
        }
    }
}

/// `chess-server worker`: opens the database and the engine, then analyses finished games until Ctrl-C or SIGTERM.
async fn run_worker(config: Config) -> ExitCode {
    if !config.coach.enabled {
        eprintln!(
            "The coach is switched off (CHESS_COACH_ENABLED=false), so there is nothing for a worker to do."
        );
        return ExitCode::from(2);
    }
    if config.database.url.is_none() {
        eprintln!(
            "The worker needs CHESS_DATABASE_URL: it is a separate process, so it cannot see games kept in the web \
             server's memory, and it has nowhere to keep what it finds."
        );
        return ExitCode::from(2);
    }
    let _log_guard = match logging::init(&config) {
        Ok(guards) => guards,
        Err(e) => {
            eprintln!(
                "Cannot write the log files in {}: {e}",
                config.log_dir.display()
            );
            return ExitCode::from(2);
        }
    };
    let stores = match startup::open_store(&config).await {
        Ok(opened) => opened,
        Err(problem) => {
            tracing::error!("{problem}");
            eprintln!("{problem}");
            return ExitCode::from(1);
        }
    };
    tracing::info!(
        "Coach worker: database {}, depth {}, games that ended within the last {} days.",
        config.database.describe(),
        config.coach.depth,
        config.coach.window_days
    );
    let engine = Arc::new(engines::build(&config));
    // Not started here: a search starts the one process the worker uses, and a worker that begins while Stockfish is
    // missing waits and retries instead of stopping.
    let (stop_tx, stop_rx) = tokio::sync::watch::channel(false);
    tokio::spawn(async move {
        shutdown().await;
        let _ = stop_tx.send(true);
    });
    startup::run_coach_worker(&config, stores.coach, engine.clone(), stop_rx).await;
    engine.close().await;
    ExitCode::SUCCESS
}

/// Resolves on Ctrl-C (or SIGTERM on Unix), so the server stops taking requests and the engines are shut down.
async fn shutdown() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let terminate = async {
        if let Ok(mut term) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            term.recv().await;
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();
    tokio::select! {
        _ = ctrl_c => {},
        _ = terminate => {},
    }
    tracing::info!("Shutting down.");
}
