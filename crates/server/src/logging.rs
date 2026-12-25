//! Sets up the logs, using the `logbook` framework (its own repository, next to this one).
//!
//! Four logs, each its own file in `CHESS_LOG_DIR`, every line stamped with an ISO timestamp, a level and a category column:
//!
//! | File | What |
//! |---|---|
//! | `chess-access.log` | one line per API call and WebSocket connection, with how long it took |
//! | `chess-app.log` | start-up, warnings, errors, and (with `RUST_LOG=info,branch=debug`) the result of logged `if` checks |
//! | `chess-jobs.log` | the daily puzzle job, housekeeping, the review passes that run after a move |
//! | `chess-engine.log` | Stockfish launches and slow, failed or cancelled searches (and every search at `RUST_LOG=...engine=debug`) |
//!
//! The console shows the app and jobs logs. The per-request timing lines stay in their file (`CHESS_LOG_CONSOLE` changes this).

use std::io;

use logbook::Console;

use crate::config::Config;

/// Starts logging. Keep the returned guard alive until the program ends, so the last lines are written.
pub fn init(config: &Config) -> io::Result<logbook::Guard> {
    let console = if config.log_console.is_empty() {
        Console::new().off()
    } else {
        Console::new()
            .categories(&config.log_console)
            .filter(&config.log_console_level)
    };
    logbook::init(
        logbook::Config::new(&config.log_dir)
            .prefix("chess-")
            .file_filter(&config.log_file_filter)
            .console(console),
    )
}
