//! Rules for background work that are the same wherever it runs.

use std::time::Duration;

/// Bumped when the way a game is analysed changes (depth, engine, what is stored), so older results can be told apart and
/// redone. A game analysed under another version counts as not analysed.
pub const ANALYSIS_VERSION: u32 = 1;

/// A job that has been taken this many times without finishing is given up on.
pub const MAX_ATTEMPTS: u32 = 5;

/// The kind of job that analyses one finished game.
pub const ANALYSE_GAME: &str = "ANALYSE_GAME";

/// The key that makes queueing the same analysis twice harmless.
pub fn dedupe_key(kind: &str, source_kind: &str, source_id: &str, version: u32) -> String {
    format!(
        "{}:{source_kind}:{source_id}:v{version}",
        kind.to_ascii_lowercase()
    )
}

/// How long to wait before the next attempt: 30 s, 1 min, 2 min, 4 min ... at most an hour. `jitter` (0 to 1, from anything
/// that differs between jobs) spreads out jobs that failed together so they do not all come back in the same second.
pub fn retry_delay(attempts: u32, jitter: f64) -> Duration {
    let exponent = attempts.saturating_sub(1).min(7);
    let base = 30u64.saturating_mul(1u64 << exponent).min(3600);
    let spread = 1.0 + 0.25 * jitter.clamp(0.0, 1.0);
    Duration::from_secs_f64(base as f64 * spread)
}

/// How soon a game should be analysed: 0 for one that has just finished (the player may be about to ask), 1 for the last
/// week, 2 for older ones.
pub fn priority_for(finished_ago: chrono::Duration) -> u8 {
    if finished_ago <= chrono::Duration::hours(1) {
        0
    } else if finished_ago <= chrono::Duration::days(7) {
        1
    } else {
        2
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waits_grow_and_are_capped() {
        let waits: Vec<u64> = (1..=9).map(|n| retry_delay(n, 0.0).as_secs()).collect();
        assert_eq!(waits, vec![30, 60, 120, 240, 480, 960, 1920, 3600, 3600]);
    }

    #[test]
    fn jitter_only_lengthens_and_only_a_little() {
        assert!(retry_delay(3, 1.0) > retry_delay(3, 0.0));
        assert!(retry_delay(3, 1.0).as_secs_f64() <= 120.0 * 1.25 + 1e-9);
        assert_eq!(
            retry_delay(3, 7.0),
            retry_delay(3, 1.0),
            "out of range is clamped"
        );
    }

    #[test]
    fn the_key_names_the_game_and_the_version() {
        assert_eq!(
            dedupe_key(ANALYSE_GAME, "MATCH", "m-1", 1),
            "analyse_game:MATCH:m-1:v1"
        );
        assert_ne!(
            dedupe_key(ANALYSE_GAME, "MATCH", "m-1", 1),
            dedupe_key(ANALYSE_GAME, "MATCH", "m-1", 2)
        );
    }

    #[test]
    fn recent_games_come_first() {
        assert_eq!(priority_for(chrono::Duration::minutes(5)), 0);
        assert_eq!(priority_for(chrono::Duration::days(2)), 1);
        assert_eq!(priority_for(chrono::Duration::days(20)), 2);
    }
}
