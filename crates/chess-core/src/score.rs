//! Engine scores and move grading.
//!
//! A move is graded by how much evaluation it gave away compared with the engine's best move at the same depth. Both
//! scores must be from the point of view of the side that moved. A mate score outranks any centipawn score: it is
//! mapped to a value far beyond any centipawn figure, so throwing away a forced mate, or walking into one, is always a
//! blunder.

/// An engine evaluation: centipawns, or a forced mate in N moves.
///
/// Which side the sign is relative to depends on where the score is used and is stated there. For mate, a positive
/// number means the reference side mates in that many moves, a negative number means it is mated in that many moves,
/// and zero means mate has just been delivered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Score {
    Centipawns(i32),
    Mate(i32),
}

impl Score {
    pub fn centipawns(cp: i32) -> Score {
        Score::Centipawns(cp)
    }

    pub fn mate_in(moves: i32) -> Score {
        Score::Mate(moves)
    }

    pub fn is_mate(self) -> bool {
        matches!(self, Score::Mate(_))
    }

    /// The centipawn value, or `None` for a mate.
    pub fn cp(self) -> Option<i32> {
        match self {
            Score::Centipawns(cp) => Some(cp),
            Score::Mate(_) => None,
        }
    }

    /// The mate distance, or `None` for a centipawn score.
    pub fn mate(self) -> Option<i32> {
        match self {
            Score::Mate(n) => Some(n),
            Score::Centipawns(_) => None,
        }
    }

    /// The same evaluation seen from the other side.
    pub fn negate(self) -> Score {
        match self {
            Score::Centipawns(cp) => Score::Centipawns(-cp),
            Score::Mate(0) => Score::Mate(0),
            Score::Mate(n) => Score::Mate(-n),
        }
    }
}

/// How good a played move was.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MoveClassification {
    Best,
    Good,
    Inaccuracy,
    Mistake,
    Blunder,
}

impl MoveClassification {
    pub fn label(self) -> &'static str {
        match self {
            MoveClassification::Best => "Best",
            MoveClassification::Good => "Good",
            MoveClassification::Inaccuracy => "Inaccuracy",
            MoveClassification::Mistake => "Mistake",
            MoveClassification::Blunder => "Blunder",
        }
    }
}

impl MoveClassification {
    /// The inverse of [`label`](Self::label).
    pub fn from_label(label: &str) -> Option<MoveClassification> {
        [
            MoveClassification::Best,
            MoveClassification::Good,
            MoveClassification::Inaccuracy,
            MoveClassification::Mistake,
            MoveClassification::Blunder,
        ]
        .into_iter()
        .find(|c| c.label() == label)
    }
}

/// Value of "mate now". Mate in N is worth this minus N.
pub const MATE_VALUE: i32 = 100_000;
/// Loss below this many centipawns is Good.
pub const GOOD_BELOW: i32 = 50;
/// Loss below this is an Inaccuracy.
pub const INACCURACY_BELOW: i32 = 100;
/// Loss below this is a Mistake. At or above it is a Blunder.
pub const MISTAKE_BELOW: i32 = 200;

/// A single comparable number for a score. Higher is better for the side the score is from.
pub fn value(score: Score) -> i32 {
    match score {
        Score::Centipawns(cp) => cp,
        Score::Mate(0) => MATE_VALUE,
        Score::Mate(n) if n > 0 => MATE_VALUE - n,
        Score::Mate(n) => -MATE_VALUE - n,
    }
}

/// Centipawns given away. Never negative.
pub fn centipawn_loss(best_before: Score, after: Score) -> i32 {
    (value(best_before) - value(after)).max(0)
}

/// Grades a move.
///
/// * `played_engines_first_choice`: true when the played move is the engine's first move in the position
/// * `best_before`: engine evaluation before the move, from the mover's point of view
/// * `after`: engine evaluation after the move, from the mover's point of view
pub fn classify(
    played_engines_first_choice: bool,
    best_before: Score,
    after: Score,
) -> MoveClassification {
    if played_engines_first_choice {
        return MoveClassification::Best;
    }
    let loss = centipawn_loss(best_before, after);
    if loss < GOOD_BELOW {
        MoveClassification::Good
    } else if loss < INACCURACY_BELOW {
        MoveClassification::Inaccuracy
    } else if loss < MISTAKE_BELOW {
        MoveClassification::Mistake
    } else {
        MoveClassification::Blunder
    }
}

#[cfg(test)]
mod tests {
    use super::MoveClassification::*;
    use super::*;

    fn cp(n: i32) -> Score {
        Score::centipawns(n)
    }

    fn mate(n: i32) -> Score {
        Score::mate_in(n)
    }

    #[test]
    fn the_engines_first_choice_is_always_best() {
        assert_eq!(classify(true, cp(300), cp(-500)), Best);
    }

    #[test]
    fn centipawn_loss_picks_the_label() {
        assert_eq!(classify(false, cp(30), cp(30)), Good);
        assert_eq!(classify(false, cp(30), cp(60)), Good);
        assert_eq!(classify(false, cp(30), cp(-19)), Good);
        assert_eq!(classify(false, cp(30), cp(-20)), Inaccuracy);
        assert_eq!(classify(false, cp(100), cp(0)), Mistake);
        assert_eq!(classify(false, cp(100), cp(-99)), Mistake);
        assert_eq!(classify(false, cp(100), cp(-100)), Blunder);
    }

    #[test]
    fn a_mate_score_outranks_any_centipawn_score() {
        // Had mate in 3, now only +900 centipawns: the forced mate was thrown away.
        assert_eq!(classify(false, mate(3), cp(900)), Blunder);
        // Was +500, now gets mated.
        assert_eq!(classify(false, cp(500), mate(-2)), Blunder);
        // Delaying a mate by two moves costs almost nothing.
        assert_eq!(classify(false, mate(2), mate(4)), Good);
        // Being mated sooner is worse than being mated later.
        assert!(value(mate(-2)) < value(mate(-5)));
        assert!(value(mate(1)) > value(cp(5000)));
    }

    #[test]
    fn an_improvement_is_never_negative_loss() {
        assert_eq!(centipawn_loss(cp(10), cp(200)), 0);
    }

    #[test]
    fn scores_negate() {
        assert_eq!(cp(25).negate(), cp(-25));
        assert_eq!(mate(3).negate(), mate(-3));
        assert_eq!(mate(0).negate(), mate(0));
    }

    #[test]
    fn a_label_parses_back_to_its_grade() {
        for c in [Best, Good, Inaccuracy, Mistake, Blunder] {
            assert_eq!(MoveClassification::from_label(c.label()), Some(c));
        }
        assert_eq!(MoveClassification::from_label("Brilliant"), None);
        assert_eq!(MoveClassification::from_label("best"), None);
    }

    #[test]
    fn labels_match_the_api() {
        let labels: Vec<_> = [Best, Good, Inaccuracy, Mistake, Blunder]
            .iter()
            .map(|c| c.label())
            .collect();
        assert_eq!(labels, ["Best", "Good", "Inaccuracy", "Mistake", "Blunder"]);
    }
}
