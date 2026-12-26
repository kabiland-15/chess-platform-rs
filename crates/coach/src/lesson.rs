//! The lesson of one finished game: where it turned.
//!
//! A game "turned" when a person's move took them from a winning or level position to a losing one. That is read from the
//! engine's evaluations alone, as chances of winning, so no language model and no chess judgement of our own is involved.

use crate::winprob::win_percent;

/// From this chance of winning (in percent) a position counts as winning.
pub const WINNING_FROM: f64 = 70.0;
/// At or below this chance a position counts as losing.
pub const LOSING_UP_TO: f64 = 30.0;

/// How a position stood for one side.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Standing {
    Winning,
    Level,
    Losing,
}

impl Standing {
    /// `value` is from the side asked about, as in [`crate::Finding::eval_before`].
    pub fn of(value: i32) -> Standing {
        let chance = win_percent(value);
        if chance >= WINNING_FROM {
            Standing::Winning
        } else if chance <= LOSING_UP_TO {
            Standing::Losing
        } else {
            Standing::Level
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Standing::Winning => "WINNING",
            Standing::Level => "LEVEL",
            Standing::Losing => "LOSING",
        }
    }
}

/// What one move did to the position, from the mover's side.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Swing {
    pub ply: u32,
    pub eval_before: i32,
    pub eval_after: i32,
    pub win_loss: f64,
}

impl Swing {
    /// The move took the mover from winning or level to losing.
    pub fn turns_the_game(&self) -> bool {
        Standing::of(self.eval_before) != Standing::Losing
            && Standing::of(self.eval_after) == Standing::Losing
    }
}

/// The ply of the move that turned the game against its mover. A game can go back and forth, so of several such moves it is
/// the one that gave the most away (the earliest of equals). `None` when no single move did it.
pub fn turning_point(moves: impl IntoIterator<Item = Swing>) -> Option<u32> {
    moves
        .into_iter()
        .filter(Swing::turns_the_game)
        .max_by(|a, b| a.win_loss.total_cmp(&b.win_loss).then(b.ply.cmp(&a.ply)))
        .map(|s| s.ply)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn swing(ply: u32, before: i32, after: i32) -> Swing {
        Swing {
            ply,
            eval_before: before,
            eval_after: after,
            win_loss: win_percent(before) - win_percent(after),
        }
    }

    #[test]
    fn winning_level_and_losing() {
        assert_eq!(Standing::of(400), Standing::Winning);
        assert_eq!(Standing::of(0), Standing::Level);
        assert_eq!(Standing::of(-400), Standing::Losing);
    }

    #[test]
    fn a_move_from_winning_or_level_to_losing_turns_the_game() {
        assert_eq!(turning_point([swing(5, 0, -400)]), Some(5));
        assert_eq!(turning_point([swing(7, 500, -500)]), Some(7));
    }

    #[test]
    fn losing_more_of_a_lost_game_or_only_giving_up_an_edge_does_not() {
        assert_eq!(turning_point([swing(9, -400, -900)]), None);
        assert_eq!(turning_point([swing(9, 500, 0)]), None, "winning to level");
        assert_eq!(turning_point(Vec::new()), None);
    }

    #[test]
    fn of_several_the_costliest_counts_and_of_equals_the_first() {
        assert_eq!(
            turning_point([swing(3, 0, -300), swing(11, 600, -600)]),
            Some(11)
        );
        assert_eq!(
            turning_point([swing(13, 0, -400), swing(3, 0, -400)]),
            Some(3)
        );
    }
}
