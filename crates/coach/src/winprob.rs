//! From an evaluation to the chance of winning.
//!
//! A centipawn is worth far less when one side is already winning by a rook than in an equal position, so what a move
//! gave away is measured in **win probability**, not in raw centipawns. The curve is the logistic fit published for
//! Lichess's accuracy figure (the constants here are from memory of that publication; only the *shape* matters to the
//! coach, and the numbers can be re-fitted when there are enough games on this platform to do it).

use chess_core::score::MATE_VALUE;

/// Evaluations beyond this many centipawns all count as "decided" (the curve is flat there anyway).
const CLAMP_CP: i32 = 1000;
const SLOPE: f64 = 0.003_682_08;

/// The chance (0 to 100) that the side the value is from will win. `value` is a [`chess_core::score::value`], so a forced
/// mate for that side is 100 and a forced mate against it is 0.
pub fn win_percent(value: i32) -> f64 {
    if value >= MATE_VALUE - 1000 {
        return 100.0;
    }
    if value <= -MATE_VALUE + 1000 {
        return 0.0;
    }
    let cp = f64::from(value.clamp(-CLAMP_CP, CLAMP_CP));
    50.0 + 50.0 * (2.0 / (1.0 + (-SLOPE * cp).exp()) - 1.0)
}

/// How well one move was played, 0 to 100, from the win probability it gave away (in percentage points). Lichess's published
/// per-move accuracy curve (constants from memory, as above): a move that gave nothing away scores about 100.
pub fn move_accuracy(win_loss: f64) -> f64 {
    (103.1668 * (-0.04354 * win_loss).exp() - 3.1669).clamp(0.0, 100.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_equal_position_is_a_coin_toss_and_the_curve_rises() {
        assert!((win_percent(0) - 50.0).abs() < 1e-9);
        assert!(win_percent(100) > 55.0 && win_percent(100) < 60.0);
        assert!(win_percent(300) > win_percent(100));
        assert!(
            (win_percent(200) + win_percent(-200) - 100.0).abs() < 1e-9,
            "symmetric"
        );
    }

    #[test]
    fn being_far_ahead_is_all_but_decided() {
        assert!(win_percent(1000) > 97.0);
        assert_eq!(
            win_percent(1000),
            win_percent(5000),
            "beyond the clamp nothing changes"
        );
    }

    #[test]
    fn a_forced_mate_is_certain_either_way() {
        assert_eq!(win_percent(MATE_VALUE - 3), 100.0);
        assert_eq!(win_percent(-MATE_VALUE + 3), 0.0);
        assert_eq!(win_percent(MATE_VALUE), 100.0);
    }

    #[test]
    fn the_same_centipawns_cost_less_when_already_winning() {
        let equal = win_percent(0) - win_percent(-200);
        let winning = win_percent(800) - win_percent(600);
        assert!(equal > winning * 2.0, "{equal} vs {winning}");
    }

    #[test]
    fn accuracy_falls_as_more_is_given_away_and_stays_in_range() {
        assert!(move_accuracy(0.0) > 99.0);
        assert!(move_accuracy(5.0) > move_accuracy(20.0));
        assert!(move_accuracy(100.0) >= 0.0);
        assert!(move_accuracy(0.0) <= 100.0);
    }
}
