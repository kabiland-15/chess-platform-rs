//! The weekly training plan: what to work on, chosen by fixed rules, and how to tell whether anything changed.
//!
//! The plan is deliberately plain. It takes the weaknesses the coach has already measured ([`crate::weakness`]), picks at most
//! [`MAX_FOCUS`] of them by what they cost, and gives each a few exercises from a short fixed menu:
//!
//! * **Puzzles**: the person's own puzzles (made from their own games) whose position is one of their findings in the category.
//! * **Review**: look at their own costliest moves in the category. Done when the person says so; nothing can see a person reading.
//! * **Play**: finish a couple of games against the kind of opponent the weakness showed up against. Done when they are analysed.
//!
//! What it does not do, and says so: it does not know which exercise helps a given person (there are no outcomes to learn that
//! from), so the *only* adaptation is this: a weakness that is still `PERSISTENT` after two plans changes its mix to start with a
//! review instead of more puzzles, and says that it did. And it never claims the plan *caused* a change: [`measure`] puts the rate
//! before the plan beside the rate since, each with its interval and number of chances, and calls a difference only when the
//! intervals do not overlap (conservative: overlapping intervals can still hide a real difference).

use chrono::{Datelike, Duration, NaiveDate, NaiveDateTime};
use serde::{Deserialize, Serialize};

use crate::counters::Category;
use crate::ports::{CounterRow, Opponent};
use crate::stats::wilson;
use crate::summary::Phase;
use crate::weakness::{State, Weakness};

/// Names the rules that made a plan, so a later way of choosing (a learned one) can be told apart in stored plans.
pub const GENERATOR: &str = "rules-1";
/// Weaknesses a plan works on at once. More than a few is a list nobody follows.
pub const MAX_FOCUS: usize = 3;
/// Items in a plan: about one a day.
pub const MAX_ITEMS: usize = 7;
pub const PUZZLES_PER_ITEM: u32 = 3;
pub const REVIEWS_PER_ITEM: u32 = 3;
/// A review that starts a stalled weakness's week is longer.
pub const REVIEWS_WHEN_STALLED: u32 = 5;
pub const GAMES_PER_ITEM: u32 = 2;
/// Plans in a row a weakness may stay `PERSISTENT` before its mix changes.
pub const STALLED_AFTER: usize = 2;
/// Fewer chances than this since the plan began say nothing about whether it changed.
pub const MIN_CHANCES_SINCE: u32 = 10;

/// The Monday of the week a day falls in. Weeks are UTC.
pub fn week_start(day: NaiveDate) -> NaiveDate {
    day - Duration::days(i64::from(day.weekday().num_days_from_monday()))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Puzzles,
    Review,
    Play,
}

impl Kind {
    /// Permanent, stored.
    pub fn code(self) -> u8 {
        match self {
            Kind::Puzzles => 1,
            Kind::Review => 2,
            Kind::Play => 3,
        }
    }

    pub fn from_code(code: u8) -> Option<Kind> {
        [Kind::Puzzles, Kind::Review, Kind::Play]
            .into_iter()
            .find(|k| k.code() == code)
    }

    pub fn key(self) -> &'static str {
        match self {
            Kind::Puzzles => "PUZZLES",
            Kind::Review => "REVIEW",
            Kind::Play => "PLAY",
        }
    }

    /// Whether the coach can see that it was done. A review cannot be seen; the person says so.
    pub fn automatic(self) -> bool {
        !matches!(self, Kind::Review)
    }
}

/// What a person does to an item by hand.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mark {
    Done,
    Skip,
}

/// A rate with the chances it rests on.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Rate {
    pub opportunities: u32,
    pub failures: u32,
    pub rate: Option<f64>,
    pub low: Option<f64>,
    pub high: Option<f64>,
}

impl Rate {
    pub fn of(failures: u32, opportunities: u32) -> Rate {
        let interval = wilson(failures, opportunities);
        Rate {
            opportunities,
            failures,
            rate: (opportunities > 0).then(|| f64::from(failures) / f64::from(opportunities)),
            low: interval.map(|i| i.0),
            high: interval.map(|i| i.1),
        }
    }
}

/// One weakness a plan works on, with where it stood when the plan was made.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Focus {
    pub category: String,
    pub opponent: String,
    pub phase: Option<String>,
    /// The weakness state when the plan was made.
    pub state: String,
    /// Percentage points of winning chances this cost per game.
    pub impact: f64,
    /// The last 90 days up to the moment the plan was made.
    pub before: Rate,
    /// The week's mix starts with a review because earlier plans did not move it.
    pub review_first: bool,
    /// Improving: kept on the plan one more week, with less to do, rather than dropped on one good window.
    pub maintenance: bool,
}

impl Focus {
    pub fn category(&self) -> Option<Category> {
        Category::from_key(&self.category)
    }

    pub fn opponent(&self) -> Option<Opponent> {
        Opponent::from_key(&self.opponent)
    }

    pub fn phase(&self) -> Option<Phase> {
        self.phase
            .as_deref()
            .and_then(|p| Phase::ALL.into_iter().find(|x| x.key() == p))
    }

    fn same_as(&self, w: &Weakness) -> bool {
        self.category == w.category.key()
            && self.opponent == w.opponent.key()
            && self.phase.as_deref() == w.phase.map(Phase::key)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    pub id: String,
    /// Which focus this belongs to (index into [`Plan::focus`]).
    pub focus: usize,
    pub position: u32,
    pub kind: Kind,
    /// How many puzzles solved, moves reviewed or games played make it done.
    pub target: u32,
    pub done_at: Option<NaiveDateTime>,
    pub skipped_at: Option<NaiveDateTime>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Plan {
    pub id: String,
    pub subject: String,
    pub week_start: NaiveDate,
    pub created_at: NaiveDateTime,
    pub generator: String,
    pub focus: Vec<Focus>,
    pub notes: Vec<String>,
    pub items: Vec<Item>,
}

pub struct Inputs<'a> {
    pub subject: &'a str,
    pub now: NaiveDateTime,
    /// What the coach has measured now (all of them; this picks).
    pub weaknesses: &'a [Weakness],
    /// Earlier weeks' plans, newest first.
    pub previous: &'a [Plan],
    /// How many unsolved puzzles of the person's own are in a category.
    pub puzzles_open: &'a dyn Fn(Category) -> u32,
    pub new_id: &'a dyn Fn() -> String,
}

fn items_for(f: &Focus, open_puzzles: u32) -> Vec<(Kind, u32)> {
    let opponent = f.opponent();
    let mut play = (opponent != Some(Opponent::Imported)).then_some((Kind::Play, GAMES_PER_ITEM));
    if f.maintenance {
        let n = open_puzzles.min(2);
        return if n > 0 {
            vec![(Kind::Puzzles, n)]
        } else {
            vec![]
        };
    }
    let mut out = Vec::new();
    if f.review_first {
        out.push((Kind::Review, REVIEWS_WHEN_STALLED));
        let n = open_puzzles.min(2);
        if n > 0 {
            out.push((Kind::Puzzles, n));
        }
    } else {
        let n = open_puzzles.min(PUZZLES_PER_ITEM);
        if n > 0 {
            out.push((Kind::Puzzles, n));
        }
        out.push((Kind::Review, REVIEWS_PER_ITEM));
    }
    out.extend(play.take());
    out
}

/// Makes the plan for the week of `now`, or `None` when nothing is worth working on (the caller says so; no empty plan is kept).
pub fn build(i: &Inputs) -> Option<Plan> {
    let week = week_start(i.now.date());
    let last = i.previous.first();
    let mut notes = Vec::new();

    let mut work: Vec<&Weakness> = i
        .weaknesses
        .iter()
        .filter(|w| {
            matches!(
                w.state,
                State::Emerging | State::Persistent | State::Situational | State::NoTrend
            )
        })
        .collect();
    // An improving weakness that was being worked on last week and was not yet improving then stays one more week, lightly.
    let mut easing: Vec<&Weakness> = i
        .weaknesses
        .iter()
        .filter(|w| w.state == State::Improving)
        .collect();
    let mut maintained: Vec<&Weakness> = Vec::new();
    easing.retain(|w| {
        let keep = last.is_some_and(|p| {
            p.focus
                .iter()
                .any(|f| f.same_as(w) && f.state != State::Improving.key())
        });
        if keep {
            maintained.push(w);
        }
        !keep
    });
    let order = |a: &&Weakness, b: &&Weakness| {
        b.impact
            .partial_cmp(&a.impact)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(a.category.code().cmp(&b.category.code()))
            .then(a.opponent.code().cmp(&b.opponent.code()))
    };
    work.sort_by(order);
    maintained.sort_by(order);

    let candidates: Vec<(&Weakness, bool)> = work
        .into_iter()
        .map(|w| (w, false))
        .chain(maintained.into_iter().map(|w| (w, true)))
        .collect();
    if candidates.is_empty() {
        return None;
    }
    if candidates.len() > MAX_FOCUS {
        notes.push(format!(
            "{} more pattern{} could be worked on; the plan keeps to {} so it can be followed.",
            candidates.len() - MAX_FOCUS,
            if candidates.len() - MAX_FOCUS == 1 {
                ""
            } else {
                "s"
            },
            MAX_FOCUS
        ));
    }

    let mut focus = Vec::new();
    for (w, maintenance) in candidates.into_iter().take(MAX_FOCUS) {
        let stalled = w.state == State::Persistent
            && i.previous.len() >= STALLED_AFTER
            && i.previous.iter().take(STALLED_AFTER).all(|p| {
                p.focus
                    .iter()
                    .any(|f| f.same_as(w) && f.state == State::Persistent.key())
            });
        let name = format!("{} against {}", w.category.title(), w.opponent.key());
        if stalled {
            notes.push(format!(
                "{name} has been on your plan for {STALLED_AFTER} weeks without easing, so this week starts with a review of your own mistakes instead of more puzzles. The coach does not know which works better for you."
            ));
        }
        if maintenance {
            notes.push(format!(
                "{name} is improving. It stays on the plan one more week with less to do, and then comes off if it keeps improving."
            ));
        }
        focus.push(Focus {
            category: w.category.key(),
            opponent: w.opponent.key().to_string(),
            phase: w.phase.map(|p| p.key().to_string()),
            state: w.state.key().to_string(),
            impact: w.impact,
            before: Rate::of(w.last_90.failures, w.last_90.opportunities),
            review_first: stalled,
            maintenance,
        });
    }
    for w in &easing {
        notes.push(format!(
            "{} against {} is improving and is not on this week's plan.",
            w.category.title(),
            w.opponent.key()
        ));
    }

    // Round-robin: every weakness's first item, then every one's second, and so on, cut at a week's worth.
    let per_focus: Vec<Vec<(Kind, u32)>> = focus
        .iter()
        .map(|f| {
            let open = f.category().map_or(0, |c| (i.puzzles_open)(c));
            if open == 0 && !f.maintenance {
                notes.push(format!(
                    "You have no unsolved puzzle of your own for \"{}\" yet. Puzzles are made each day from your own games, so some may come.",
                    f.category().map_or(f.category.clone(), |c| c.title())
                ));
            }
            items_for(f, open)
        })
        .collect();
    let mut items = Vec::new();
    'rounds: for round in 0..3 {
        for (fi, list) in per_focus.iter().enumerate() {
            if let Some((kind, target)) = list.get(round) {
                if items.len() == MAX_ITEMS {
                    break 'rounds;
                }
                items.push(Item {
                    id: (i.new_id)(),
                    focus: fi,
                    position: items.len() as u32,
                    kind: *kind,
                    target: *target,
                    done_at: None,
                    skipped_at: None,
                });
            }
        }
    }
    Some(Plan {
        id: (i.new_id)(),
        subject: i.subject.to_string(),
        week_start: week,
        created_at: i.now,
        generator: GENERATOR.to_string(),
        focus,
        notes,
        items,
    })
}

/// How the rate in a focus's category changed, from before the plan to now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// The rate before the plan was not measured with an interval.
    NoBaseline,
    /// Fewer than [`MIN_CHANCES_SINCE`] chances since the plan began.
    TooFew,
    Lower,
    Higher,
    /// The intervals overlap. That is not proof there is no difference.
    NoClearDifference,
}

impl Verdict {
    pub fn key(self) -> &'static str {
        match self {
            Verdict::NoBaseline => "NO_BASELINE",
            Verdict::TooFew => "TOO_FEW",
            Verdict::Lower => "LOWER",
            Verdict::Higher => "HIGHER",
            Verdict::NoClearDifference => "NO_CLEAR_DIFFERENCE",
        }
    }
}

/// What every statement about change comes with.
pub const NOT_CAUSAL: &str = "This compares games before and after the plan began. It does not show that the plan caused any change: the positions, the opponents' strength and plain chance differ from week to week.";

#[derive(Debug, Clone, PartialEq)]
pub struct Change {
    pub before: Rate,
    pub since: Rate,
    pub verdict: Verdict,
}

fn counts(rows: &[CounterRow], f: &Focus, from: NaiveDateTime) -> (u32, u32) {
    let (Some(category), Some(opponent)) = (f.category(), f.opponent()) else {
        return (0, 0);
    };
    let phase = f.phase();
    rows.iter()
        .filter(|r| {
            r.played_on >= from
                && r.category == category
                && r.opponent == opponent
                && phase.is_none_or(|p| r.phase == p)
        })
        .fold((0, 0), |(o, x), r| (o + r.opportunities, x + r.failures))
}

/// The rate in a focus's scope among games played since `from`, set beside what it was before.
pub fn measure(f: &Focus, rows: &[CounterRow], from: NaiveDateTime) -> Change {
    let (opportunities, failures) = counts(rows, f, from);
    let since = Rate::of(failures, opportunities);
    let verdict = match (f.before.low, f.before.high, since.low, since.high) {
        _ if since.opportunities < MIN_CHANCES_SINCE => Verdict::TooFew,
        (Some(b_low), Some(b_high), Some(s_low), Some(s_high)) => {
            if s_high < b_low {
                Verdict::Lower
            } else if s_low > b_high {
                Verdict::Higher
            } else {
                Verdict::NoClearDifference
            }
        }
        _ => Verdict::NoBaseline,
    };
    Change {
        before: f.before.clone(),
        since,
        verdict,
    }
}

/// Games of this kind of opponent played and analysed since `from`.
pub fn games_since(rows: &[CounterRow], opponent: Opponent, from: NaiveDateTime) -> u32 {
    let mut seen = std::collections::HashSet::new();
    for r in rows
        .iter()
        .filter(|r| r.played_on >= from && r.opponent == opponent)
    {
        seen.insert((r.source_kind.as_str(), r.source_id.as_str()));
    }
    seen.len() as u32
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::motifs::Motif;
    use crate::weakness::{Reference, ReferenceSource, Window};
    use std::cell::Cell;

    fn day(d: u32) -> NaiveDateTime {
        NaiveDate::from_ymd_opt(2026, 12, d)
            .unwrap()
            .and_hms_opt(10, 0, 0)
            .unwrap()
    }

    fn window(o: u32, x: u32) -> Window {
        Window {
            opportunities: o,
            failures: x,
            rate: (o > 0).then(|| f64::from(x) / f64::from(o)),
            interval: wilson(x, o),
        }
    }

    fn weak(category: Category, opponent: Opponent, state: State, impact: f64) -> Weakness {
        Weakness {
            category,
            opponent,
            phase: None,
            state,
            opportunities: 60,
            failures: 18,
            games: 20,
            failing_games: 12,
            rate: Some(0.3),
            interval: wilson(18, 60),
            reference: Reference {
                rate: 0.1,
                source: ReferenceSource::Provisional,
                people: None,
            },
            p_value: Some(0.001),
            last_30: window(20, 7),
            last_60: window(40, 12),
            last_90: window(60, 18),
            average_loss: 20.0,
            impact,
            reasons: vec![],
        }
    }

    fn make(
        now: NaiveDateTime,
        weaknesses: &[Weakness],
        previous: &[Plan],
        open: u32,
    ) -> Option<Plan> {
        let n = Cell::new(0);
        let new_id = || {
            n.set(n.get() + 1);
            format!("id{}", n.get())
        };
        build(&Inputs {
            subject: "alice",
            now,
            weaknesses,
            previous,
            puzzles_open: &|_| open,
            new_id: &new_id,
        })
    }

    #[test]
    fn weeks_start_on_monday() {
        let monday = NaiveDate::from_ymd_opt(2026, 12, 7).unwrap();
        assert_eq!(week_start(monday), monday);
        assert_eq!(week_start(monday + Duration::days(6)), monday);
        assert_eq!(
            week_start(monday + Duration::days(7)),
            monday + Duration::days(7)
        );
    }

    #[test]
    fn nothing_to_work_on_makes_no_plan() {
        assert!(make(day(14), &[], &[], 5).is_none());
        let quiet = [
            weak(Category::Accuracy, Opponent::Human, State::NoWeakness, 3.0),
            weak(
                Category::Accuracy,
                Opponent::Bot,
                State::InsufficientData,
                3.0,
            ),
            weak(Category::Accuracy, Opponent::BotMid, State::Resolved, 3.0),
        ];
        assert!(make(day(14), &quiet, &[], 5).is_none());
        let easing = [weak(
            Category::Accuracy,
            Opponent::Human,
            State::Improving,
            3.0,
        )];
        assert!(
            make(day(14), &easing, &[], 5).is_none(),
            "an improving weakness that was not on last week's plan stays off"
        );
    }

    #[test]
    fn the_plan_works_on_the_costliest_few_and_is_cut_to_a_week() {
        let ws = [
            weak(
                Category::Missed(Motif::Fork),
                Opponent::Human,
                State::Persistent,
                5.0,
            ),
            weak(Category::Accuracy, Opponent::BotMid, State::Emerging, 9.0),
            weak(
                Category::HoldDefence,
                Opponent::Human,
                State::Situational,
                2.0,
            ),
            weak(
                Category::ConvertAdvantage,
                Opponent::Human,
                State::NoTrend,
                1.0,
            ),
        ];
        let p = make(day(14), &ws, &[], 10).unwrap();
        assert_eq!(p.week_start, NaiveDate::from_ymd_opt(2026, 12, 14).unwrap());
        assert_eq!(
            p.focus
                .iter()
                .map(|f| f.category.as_str())
                .collect::<Vec<_>>(),
            vec!["ACCURACY", "MISSED_FORK", "HOLD_DEFENCE"],
            "by impact; the fourth is left out"
        );
        assert!(p.notes.iter().any(|n| n.contains("1 more pattern")));
        assert_eq!(
            p.items.len(),
            MAX_ITEMS,
            "three focuses of three items, cut at seven"
        );
        // Every focus gets its first item before any gets a second.
        assert_eq!(
            p.items.iter().map(|i| i.focus).collect::<Vec<_>>(),
            vec![0, 1, 2, 0, 1, 2, 0]
        );
        assert_eq!(p.items[0].kind, Kind::Puzzles);
        assert_eq!(p.items[0].target, PUZZLES_PER_ITEM);
        assert_eq!(p.items[3].kind, Kind::Review);
        assert!(
            p.items
                .iter()
                .enumerate()
                .all(|(n, i)| i.position == n as u32)
        );
        assert_eq!(p.focus[0].before, Rate::of(18, 60));
    }

    #[test]
    fn without_puzzles_of_ones_own_the_plan_says_so_and_does_not_invent_any() {
        let ws = [weak(
            Category::Missed(Motif::Fork),
            Opponent::Human,
            State::Persistent,
            5.0,
        )];
        let p = make(day(14), &ws, &[], 0).unwrap();
        assert!(p.items.iter().all(|i| i.kind != Kind::Puzzles));
        assert!(p.notes.iter().any(|n| n.contains("no unsolved puzzle")));
        let few = make(day(14), &ws, &[], 2).unwrap();
        assert_eq!(few.items[0].target, 2, "no more puzzles than there are");
    }

    #[test]
    fn imported_games_get_no_play_item_because_one_cannot_choose_to_play_them() {
        let ws = [weak(
            Category::Accuracy,
            Opponent::Imported,
            State::Persistent,
            5.0,
        )];
        let p = make(day(14), &ws, &[], 3).unwrap();
        assert!(p.items.iter().all(|i| i.kind != Kind::Play));
    }

    #[test]
    fn a_weakness_that_stays_persistent_for_two_plans_starts_with_a_review() {
        let w = [weak(
            Category::Missed(Motif::Fork),
            Opponent::Human,
            State::Persistent,
            5.0,
        )];
        let first = make(day(7), &w, &[], 5).unwrap();
        assert!(!first.focus[0].review_first);
        let second = make(day(14), &w, std::slice::from_ref(&first), 5).unwrap();
        assert!(
            !second.focus[0].review_first,
            "one earlier plan is not yet two"
        );
        let third = make(day(21), &w, &[second.clone(), first.clone()], 5).unwrap();
        assert!(third.focus[0].review_first);
        assert_eq!(third.items[0].kind, Kind::Review);
        assert_eq!(third.items[0].target, REVIEWS_WHEN_STALLED);
        assert!(third.notes.iter().any(|n| n.contains("without easing")));
        // A weakness that eased in between is not stalled.
        let mut eased = second.clone();
        eased.focus[0].state = State::Emerging.key().to_string();
        let again = make(day(21), &w, &[eased, first], 5).unwrap();
        assert!(!again.focus[0].review_first);
    }

    #[test]
    fn an_improving_weakness_stays_one_week_lightly_and_then_goes() {
        let persistent = [weak(
            Category::Accuracy,
            Opponent::Human,
            State::Persistent,
            5.0,
        )];
        let before = make(day(7), &persistent, &[], 5).unwrap();
        let improving = [weak(
            Category::Accuracy,
            Opponent::Human,
            State::Improving,
            5.0,
        )];
        let lightly = make(day(14), &improving, &[before], 5).unwrap();
        assert!(lightly.focus[0].maintenance);
        assert_eq!(lightly.items.len(), 1, "puzzles only");
        assert_eq!(lightly.items[0].kind, Kind::Puzzles);
        assert_eq!(lightly.items[0].target, 2);
        assert!(lightly.notes.iter().any(|n| n.contains("one more week")));
        // The week after, still improving: off the plan (and so is the plan).
        assert!(make(day(21), &improving, &[lightly], 5).is_none());
    }

    #[test]
    fn ties_are_broken_the_same_way_every_time() {
        let ws = [
            weak(
                Category::HoldDefence,
                Opponent::Human,
                State::Persistent,
                4.0,
            ),
            weak(Category::Accuracy, Opponent::Human, State::Persistent, 4.0),
        ];
        let a = make(day(14), &ws, &[], 5).unwrap();
        let reversed = [ws[1].clone(), ws[0].clone()];
        let b = make(day(14), &reversed, &[], 5).unwrap();
        assert_eq!(a.focus, b.focus);
    }

    fn row(
        kind: &str,
        id: &str,
        at: NaiveDateTime,
        category: Category,
        opponent: Opponent,
        o: u32,
        x: u32,
    ) -> CounterRow {
        CounterRow {
            source_kind: kind.into(),
            source_id: id.into(),
            played_on: at,
            category,
            opponent,
            phase: Phase::Middlegame,
            opportunities: o,
            failures: x,
            loss_sum: f64::from(x) * 20.0,
        }
    }

    fn focus_of(before: Rate) -> Focus {
        Focus {
            category: "MISSED_FORK".into(),
            opponent: "HUMAN".into(),
            phase: None,
            state: "PERSISTENT".into(),
            impact: 5.0,
            before,
            review_first: false,
            maintenance: false,
        }
    }

    #[test]
    fn a_change_is_only_called_when_the_intervals_do_not_overlap() {
        let f = focus_of(Rate::of(30, 100));
        let c = Category::Missed(Motif::Fork);
        let from = day(14);
        let at = day(15);
        // 60 chances at 5% against 30% before: clearly lower.
        let low = [row("MATCH", "a", at, c, Opponent::Human, 60, 3)];
        let m = measure(&f, &low, from);
        assert_eq!((m.verdict, m.since.opportunities), (Verdict::Lower, 60));
        // 60 chances at 70%: higher.
        let high = [row("MATCH", "a", at, c, Opponent::Human, 60, 42)];
        assert_eq!(measure(&f, &high, from).verdict, Verdict::Higher);
        // 30 chances at 23%: overlaps the interval before.
        let same = [row("MATCH", "a", at, c, Opponent::Human, 30, 7)];
        assert_eq!(measure(&f, &same, from).verdict, Verdict::NoClearDifference);
        // 9 chances: too few to say, whatever the rate.
        let few = [row("MATCH", "a", at, c, Opponent::Human, 9, 0)];
        assert_eq!(measure(&f, &few, from).verdict, Verdict::TooFew);
        assert_eq!(measure(&f, &[], from).verdict, Verdict::TooFew);
    }

    #[test]
    fn only_games_since_the_plan_and_of_the_same_scope_are_counted() {
        let f = focus_of(Rate::of(30, 100));
        let c = Category::Missed(Motif::Fork);
        let rows = [
            row("MATCH", "before", day(10), c, Opponent::Human, 40, 20),
            row("MATCH", "since", day(15), c, Opponent::Human, 12, 1),
            row(
                "GAME",
                "other-opponent",
                day(15),
                c,
                Opponent::BotMid,
                50,
                50,
            ),
            row(
                "GAME",
                "other-category",
                day(15),
                Category::Accuracy,
                Opponent::Human,
                50,
                50,
            ),
        ];
        let m = measure(&f, &rows, day(14));
        assert_eq!((m.since.opportunities, m.since.failures), (12, 1));
        // A situational weakness is measured in its own phase only.
        let mut situational = focus_of(Rate::of(30, 100));
        situational.phase = Some("ENDGAME".into());
        assert_eq!(measure(&situational, &rows, day(14)).since.opportunities, 0);
    }

    #[test]
    fn a_baseline_without_an_interval_cannot_be_compared() {
        let f = focus_of(Rate::of(0, 0));
        let rows = [row(
            "MATCH",
            "a",
            day(15),
            Category::Missed(Motif::Fork),
            Opponent::Human,
            40,
            2,
        )];
        assert_eq!(measure(&f, &rows, day(14)).verdict, Verdict::NoBaseline);
    }

    #[test]
    fn games_are_counted_once_each() {
        let rows = [
            row(
                "MATCH",
                "a",
                day(15),
                Category::Accuracy,
                Opponent::Human,
                20,
                1,
            ),
            row(
                "MATCH",
                "a",
                day(15),
                Category::HoldDefence,
                Opponent::Human,
                2,
                0,
            ),
            row(
                "MATCH",
                "b",
                day(16),
                Category::Accuracy,
                Opponent::Human,
                20,
                1,
            ),
            row(
                "MATCH",
                "c",
                day(10),
                Category::Accuracy,
                Opponent::Human,
                20,
                1,
            ),
            row(
                "GAME",
                "d",
                day(16),
                Category::Accuracy,
                Opponent::BotMid,
                20,
                1,
            ),
        ];
        assert_eq!(games_since(&rows, Opponent::Human, day(14)), 2);
    }

    #[test]
    fn kinds_keep_their_codes() {
        for k in [Kind::Puzzles, Kind::Review, Kind::Play] {
            assert_eq!(Kind::from_code(k.code()), Some(k));
        }
        assert_eq!(Kind::Puzzles.code(), 1);
        assert_eq!(Kind::Review.code(), 2);
        assert_eq!(Kind::Play.code(), 3);
        assert!(!Kind::Review.automatic() && Kind::Puzzles.automatic());
    }
}
