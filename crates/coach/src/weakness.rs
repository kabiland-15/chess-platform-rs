//! From a person's counters to the list of things they keep getting wrong, with the evidence, honestly.
//!
//! Pure arithmetic over [`CounterRow`]s: no moves, no engine, no clock but the one it is given.
//!
//! What it will and will not say:
//!
//! * A **weakness** needs at least [`MIN_OPPORTUNITIES`] chances, [`MIN_FAILURES`] failures spread over at least
//!   [`MIN_FAILING_GAMES`] different games (one disastrous game is not a pattern), a rate whose Wilson 95% interval lies wholly
//!   above the reference rate, **and** a one-sided binomial p-value that survives Benjamini-Hochberg control of the false
//!   discovery rate over every category tested at once (so testing many categories does not manufacture patterns).
//! * Below [`MIN_OPPORTUNITIES`] the answer is `INSUFFICIENT_DATA`, never a guess.
//! * Opponent types are never mixed: a person is compared with the same kind of opponent.
//! * The **reference rate** is the other people's rate when at least [`MIN_PEERS`] of them have enough data, else a fixed
//!   placeholder that has **not been measured** (see [`provisional_rate`]). Every weakness says which one it used.
//!
//! The states compare the last 30 days with the 60 before them. They are rules on intervals, not a forecast.

use std::collections::{BTreeMap, HashSet};

use chrono::NaiveDateTime;

use crate::counters::Category;
use crate::ports::{CounterRow, Opponent, PeerTotal};
use crate::stats::{benjamini_hochberg, p_at_least, wilson};
use crate::summary::Phase;

pub const MIN_OPPORTUNITIES: u32 = 20;
pub const MIN_FAILURES: u32 = 5;
pub const MIN_FAILING_GAMES: u32 = 4;
/// A window shorter than this says nothing about a trend.
pub const MIN_WINDOW_OPPORTUNITIES: u32 = 10;
/// Other people needed before their rate is used as the reference.
pub const MIN_PEERS: u32 = 10;
/// ... and their combined chances.
pub const MIN_PEER_OPPORTUNITIES: u64 = 200;
/// Largest share of declared weaknesses that may be false, on average.
pub const FDR: f64 = 0.10;
/// The statistics look this far back, in days, in three windows of 30.
pub const HORIZON_DAYS: i64 = 90;

/// The reference used while too few people have played to have one of their own: how often a **typical** person fails.
///
/// **Not measured.** These are deliberately high, so that only a person who fails far more often than any plausible player is
/// flagged; being too lenient costs a missed weakness, being too strict tells someone something false about themselves.
/// They are replaced by the platform's own people as soon as [`MIN_PEERS`] of them have enough data.
pub fn provisional_rate(category: Category) -> f64 {
    match category {
        Category::Accuracy => 0.15,
        Category::ConvertAdvantage | Category::HoldDefence => 0.20,
        Category::Missed(_) => 0.40,
        Category::Allowed(_) => 0.03,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum State {
    /// Fewer than [`MIN_OPPORTUNITIES`] chances: nothing can be said yet.
    InsufficientData,
    /// Enough data and no pattern.
    NoWeakness,
    /// Elevated recently, and the earlier period was clearly not.
    Emerging,
    /// Elevated in both the recent and the earlier period.
    Persistent,
    /// Was elevated; recently clearly lower.
    Improving,
    /// Elevated in one phase of the game only.
    Situational,
    /// Was elevated three windows ago and has been below the reference since.
    Resolved,
    /// Elevated over the whole period, but the recent or the earlier part is too thin to say which way it is going.
    NoTrend,
}

impl State {
    pub fn key(self) -> &'static str {
        match self {
            State::InsufficientData => "INSUFFICIENT_DATA",
            State::NoWeakness => "NO_WEAKNESS",
            State::Emerging => "EMERGING",
            State::Persistent => "PERSISTENT",
            State::Improving => "IMPROVING",
            State::Situational => "SITUATIONAL",
            State::Resolved => "RESOLVED",
            State::NoTrend => "NO_TREND",
        }
    }

    pub fn from_key(key: &str) -> Option<State> {
        let key = key.to_ascii_uppercase();
        [
            State::InsufficientData,
            State::NoWeakness,
            State::Emerging,
            State::Persistent,
            State::Improving,
            State::Situational,
            State::Resolved,
            State::NoTrend,
        ]
        .into_iter()
        .find(|s| s.key() == key)
    }

    /// Whether this is something to work on now.
    pub fn is_weakness(self) -> bool {
        matches!(
            self,
            State::Emerging
                | State::Persistent
                | State::Improving
                | State::Situational
                | State::NoTrend
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReferenceSource {
    Peers,
    /// A placeholder that has not been measured.
    Provisional,
}

impl ReferenceSource {
    pub fn key(self) -> &'static str {
        match self {
            ReferenceSource::Peers => "PEERS",
            ReferenceSource::Provisional => "PROVISIONAL",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Reference {
    pub rate: f64,
    pub source: ReferenceSource,
    /// How many other people the rate comes from.
    pub people: Option<u32>,
}

/// Counts over one stretch of time.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Window {
    pub opportunities: u32,
    pub failures: u32,
    pub rate: Option<f64>,
    pub interval: Option<(f64, f64)>,
}

impl Window {
    fn of(t: &Tally) -> Window {
        Window {
            opportunities: t.opportunities,
            failures: t.failures,
            rate: (t.opportunities > 0).then(|| f64::from(t.failures) / f64::from(t.opportunities)),
            interval: wilson(t.failures, t.opportunities),
        }
    }

    fn enough(&self) -> bool {
        self.opportunities >= MIN_WINDOW_OPPORTUNITIES
    }

    /// Whether the window has enough chances to be compared with another.
    pub fn enough_for_trend(&self) -> bool {
        self.enough()
    }

    /// The whole interval lies above the reference.
    fn elevated(&self, reference: f64) -> bool {
        self.enough() && self.interval.is_some_and(|(lo, _)| lo > reference)
    }

    /// Enough data, the rate is under the reference, and the interval does not reach above it.
    fn fine(&self, reference: f64) -> bool {
        self.enough()
            && self.rate.is_some_and(|r| r < reference)
            && self.interval.is_some_and(|(lo, _)| lo <= reference)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Weakness {
    pub category: Category,
    pub opponent: Opponent,
    /// Set only for a situational weakness: the phase it was found in.
    pub phase: Option<Phase>,
    pub state: State,
    pub opportunities: u32,
    pub failures: u32,
    /// Games in which the chance came up, and games in which it was failed.
    pub games: u32,
    pub failing_games: u32,
    pub rate: Option<f64>,
    pub interval: Option<(f64, f64)>,
    pub reference: Reference,
    /// One-sided: how likely a person who fails at the reference rate would fail this often or more.
    pub p_value: Option<f64>,
    /// The last 30, 60 and 90 days, each including the shorter ones.
    pub last_30: Window,
    pub last_60: Window,
    pub last_90: Window,
    /// Average percentage points of winning chances one failure cost.
    pub average_loss: f64,
    /// Percentage points of winning chances this costs per game played: chances per game × rate × average loss.
    pub impact: f64,
    /// The reasons, as sentences.
    pub reasons: Vec<String>,
}

// -------------------------------------------------------------------------------------------------------------------

#[derive(Default, Clone)]
struct Tally {
    opportunities: u32,
    failures: u32,
    loss_sum: f64,
    games: HashSet<(String, String)>,
    failing_games: HashSet<(String, String)>,
}

impl Tally {
    fn add(&mut self, r: &CounterRow) {
        self.opportunities += r.opportunities;
        self.failures += r.failures;
        self.loss_sum += r.loss_sum;
        let game = (r.source_kind.clone(), r.source_id.clone());
        if r.opportunities > 0 {
            self.games.insert(game.clone());
        }
        if r.failures > 0 {
            self.failing_games.insert(game);
        }
    }

    /// The conditions for calling a rate a pattern at all, before it is compared with anything.
    fn big_enough(&self) -> bool {
        self.opportunities >= MIN_OPPORTUNITIES
            && self.failures >= MIN_FAILURES
            && self.failing_games.len() as u32 >= MIN_FAILING_GAMES
    }
}

fn reference_for(
    category: Category,
    opponent: Opponent,
    phase: Option<Phase>,
    peers: &[PeerTotal],
) -> Reference {
    let (mut opportunities, mut failures, mut people) = (0u64, 0u64, 0u32);
    for p in peers.iter().filter(|p| {
        p.category == category && p.opponent == opponent && phase.is_none_or(|ph| ph == p.phase)
    }) {
        opportunities += p.opportunities;
        failures += p.failures;
        people = people.max(p.people);
    }
    if people >= MIN_PEERS && opportunities >= MIN_PEER_OPPORTUNITIES {
        Reference {
            rate: failures as f64 / opportunities as f64,
            source: ReferenceSource::Peers,
            people: Some(people),
        }
    } else {
        Reference {
            rate: provisional_rate(category),
            source: ReferenceSource::Provisional,
            people: None,
        }
    }
}

fn age_days(now: NaiveDateTime, at: NaiveDateTime) -> i64 {
    (now - at).num_days()
}

struct Group {
    all: Tally,
    /// 0 to 30 days, 31 to 60, 61 to 90 (disjoint).
    parts: [Tally; 3],
    by_phase: BTreeMap<Phase, Tally>,
}

impl Group {
    fn new() -> Group {
        Group {
            all: Tally::default(),
            parts: Default::default(),
            by_phase: BTreeMap::new(),
        }
    }
}

/// Everything a person's counters say, for every category and opponent type they have chances in, strongest first.
pub fn assess(rows: &[CounterRow], peers: &[PeerTotal], now: NaiveDateTime) -> Vec<Weakness> {
    let mut groups: BTreeMap<(Category, Opponent), Group> = BTreeMap::new();
    for r in rows {
        let age = age_days(now, r.played_on);
        if !(0..HORIZON_DAYS).contains(&age) {
            continue;
        }
        let g = groups
            .entry((r.category, r.opponent))
            .or_insert_with(Group::new);
        g.all.add(r);
        g.parts[(age / 30) as usize].add(r);
        g.by_phase.entry(r.phase).or_default().add(r);
    }

    // The family of tests for false-discovery control: every stretch (the whole 90 days, the last 30, the 60 before) of every
    // group that is big enough to be a pattern, and (separately) every phase of such a group. A weakness that only began last
    // week would be diluted away in the 90-day figure, so the stretches are tested on their own as well.
    #[derive(Clone, Copy, PartialEq, Eq, Hash)]
    enum Scope {
        All,
        Recent,
        Earlier,
    }
    struct Test {
        key: (Category, Opponent),
        scope: Scope,
        phase: Option<Phase>,
        p: f64,
    }
    let mut overall: Vec<Test> = Vec::new();
    let mut by_phase: Vec<Test> = Vec::new();
    let earlier_of = |g: &Group| {
        let mut t = g.parts[1].clone();
        merge(&mut t, &g.parts[2]);
        t
    };
    for (key, g) in &groups {
        let r = reference_for(key.0, key.1, None, peers);
        let earlier = earlier_of(g);
        for (scope, t) in [
            (Scope::All, &g.all),
            (Scope::Recent, &g.parts[0]),
            (Scope::Earlier, &earlier),
        ] {
            if t.big_enough() {
                overall.push(Test {
                    key: *key,
                    scope,
                    phase: None,
                    p: p_at_least(t.failures, t.opportunities, r.rate),
                });
            }
        }
        for (phase, t) in &g.by_phase {
            if t.big_enough() {
                let r = reference_for(key.0, key.1, Some(*phase), peers);
                by_phase.push(Test {
                    key: *key,
                    scope: Scope::All,
                    phase: Some(*phase),
                    p: p_at_least(t.failures, t.opportunities, r.rate),
                });
            }
        }
    }
    let keep_overall = benjamini_hochberg(&overall.iter().map(|t| t.p).collect::<Vec<_>>(), FDR);
    let survives_overall: HashSet<((Category, Opponent), Scope)> = overall
        .iter()
        .zip(&keep_overall)
        .filter(|(_, k)| **k)
        .map(|(t, _)| (t.key, t.scope))
        .collect();
    let keep_phase = benjamini_hochberg(&by_phase.iter().map(|t| t.p).collect::<Vec<_>>(), FDR);
    let survives_phase: HashSet<(Category, Opponent, Phase)> = by_phase
        .iter()
        .zip(&keep_phase)
        .filter(|(_, k)| **k)
        .filter_map(|(t, _)| t.phase.map(|p| (t.key.0, t.key.1, p)))
        .collect();

    let mut out = Vec::new();
    for (key, g) in &groups {
        let (category, opponent) = *key;
        let reference = reference_for(category, opponent, None, peers);
        let all = Window::of(&g.all);
        let recent = Window::of(&g.parts[0]);
        let mut earlier_t = g.parts[1].clone();
        merge(&mut earlier_t, &g.parts[2]);
        let earlier = Window::of(&earlier_t);
        let mut last_60_t = g.parts[0].clone();
        merge(&mut last_60_t, &g.parts[1]);

        let base = |state: State, phase: Option<Phase>, t: &Tally, reasons: Vec<String>| {
            let reference = reference_for(category, opponent, phase, peers);
            let w = Window::of(t);
            let average_loss = if t.failures > 0 {
                t.loss_sum / f64::from(t.failures)
            } else {
                0.0
            };
            let games = t.games.len() as u32;
            let per_game = if games > 0 {
                f64::from(t.opportunities) / f64::from(games)
            } else {
                0.0
            };
            // Of the whole group, not the phase: impact is what the category costs per game, wherever it happens.
            Weakness {
                category,
                opponent,
                phase,
                state,
                opportunities: t.opportunities,
                failures: t.failures,
                games,
                failing_games: t.failing_games.len() as u32,
                rate: w.rate,
                interval: w.interval,
                reference,
                p_value: (t.opportunities > 0)
                    .then(|| p_at_least(t.failures, t.opportunities, reference.rate)),
                last_30: Window::of(&g.parts[0]),
                last_60: Window::of(&last_60_t),
                last_90: Window::of(&g.all),
                average_loss,
                impact: per_game * w.rate.unwrap_or(0.0) * average_loss,
                reasons,
            }
        };

        // Resolved: it was a pattern in the oldest window, and the two windows since have both been below the reference.
        let oldest = &g.parts[2];
        let was = oldest.big_enough()
            && Window::of(oldest).elevated(reference.rate)
            && g.parts[1].opportunities >= MIN_WINDOW_OPPORTUNITIES;
        if was && Window::of(&g.parts[1]).fine(reference.rate) && recent.fine(reference.rate) {
            out.push(base(
                State::Resolved,
                None,
                &g.all,
                vec![
                    "It was a pattern 60 to 90 days ago and has been below the reference in both windows since.".into(),
                ],
            ));
            continue;
        }

        if g.all.opportunities < MIN_OPPORTUNITIES {
            out.push(base(
                State::InsufficientData,
                None,
                &g.all,
                vec![format!(
                    "{} chances so far; at least {MIN_OPPORTUNITIES} are needed before anything is said.",
                    g.all.opportunities
                )],
            ));
            continue;
        }

        let passes = |scope: Scope, t: &Tally, w: &Window| {
            t.big_enough()
                && w.elevated(reference.rate)
                && survives_overall.contains(&(*key, scope))
        };
        let declared = passes(Scope::All, &g.all, &all)
            || passes(Scope::Recent, &g.parts[0], &recent)
            || passes(Scope::Earlier, &earlier_t, &earlier);
        if declared {
            let mut reasons = vec![format!(
                "{} failures in {} chances over {} games in all; in at least one stretch the whole interval is above the {} reference of {:.0}%.",
                g.all.failures,
                g.all.opportunities,
                g.all.failing_games.len(),
                reference.source.key().to_lowercase(),
                reference.rate * 100.0
            )];
            let state = if !recent.enough() {
                reasons.push(
                    "Too few chances in the last 30 days to say which way it is going.".into(),
                );
                State::NoTrend
            } else if recent.elevated(reference.rate) {
                if !earlier.enough() {
                    reasons.push(
                        "Too little history before the last 30 days to say whether this is new."
                            .into(),
                    );
                    State::NoTrend
                } else if earlier.elevated(reference.rate) {
                    State::Persistent
                } else {
                    reasons.push("The 60 days before were not above the reference.".into());
                    State::Emerging
                }
            } else if earlier.elevated(reference.rate)
                && recent
                    .interval
                    .zip(earlier.interval)
                    .is_some_and(|(r, e)| r.1 < e.0)
            {
                reasons.push("The last 30 days are clearly lower than the 60 before.".into());
                State::Improving
            } else if recent.rate.is_some_and(|r| r >= reference.rate) {
                State::Persistent
            } else {
                reasons.push("The last 30 days are lower, but not clearly so.".into());
                State::NoTrend
            };
            out.push(base(state, None, &g.all, reasons));
            continue;
        }

        // Not a pattern overall. Is it one in a single phase?
        let mut found = false;
        for (phase, t) in &g.by_phase {
            if !survives_phase.contains(&(category, opponent, *phase)) {
                continue;
            }
            let pref = reference_for(category, opponent, Some(*phase), peers);
            if !Window::of(t).elevated(pref.rate) {
                continue;
            }
            // The rest of the game must not be elevated, or it would be the category's problem, not the phase's.
            let mut rest = Tally::default();
            for (p, other) in &g.by_phase {
                if p != phase {
                    merge(&mut rest, other);
                }
            }
            if Window::of(&rest).elevated(reference.rate) {
                continue;
            }
            found = true;
            out.push(base(
                State::Situational,
                Some(*phase),
                t,
                vec![format!(
                    "Only in the {}: {} failures in {} chances there, against {} in {} chances in the rest of the game.",
                    phase.key().to_lowercase(),
                    t.failures,
                    t.opportunities,
                    rest.failures,
                    rest.opportunities
                )],
            ));
        }
        if !found {
            let reason = if g.all.big_enough() {
                "The rate is not far enough above the reference to rule out chance, once every category tested is taken into account."
            } else {
                "Fewer failures than a pattern needs: at least 5, in at least 4 different games."
            };
            out.push(base(State::NoWeakness, None, &g.all, vec![reason.into()]));
        }
    }
    out.sort_by(|a, b| {
        b.state
            .is_weakness()
            .cmp(&a.state.is_weakness())
            .then(b.impact.total_cmp(&a.impact))
            .then(a.category.cmp(&b.category))
    });
    out
}

fn merge(into: &mut Tally, other: &Tally) {
    into.opportunities += other.opportunities;
    into.failures += other.failures;
    into.loss_sum += other.loss_sum;
    into.games.extend(other.games.iter().cloned());
    into.failing_games
        .extend(other.failing_games.iter().cloned());
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::motifs::Motif;
    use chrono::NaiveDate;

    fn now() -> NaiveDateTime {
        NaiveDate::from_ymd_opt(2026, 6, 30)
            .unwrap()
            .and_hms_opt(12, 0, 0)
            .unwrap()
    }

    /// A tiny deterministic generator (xorshift), so the synthetic players are the same every run.
    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> f64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 >> 11) as f64 / (1u64 << 53) as f64
        }
    }

    /// One counter row for game `n`, `days_ago` days ago, drawing each of `chances` chances as a failure with probability `rate`.
    fn game(
        rng: &mut Rng,
        n: usize,
        days_ago: i64,
        category: Category,
        phase: Phase,
        chances: u32,
        rate: f64,
    ) -> CounterRow {
        let failures = (0..chances).filter(|_| rng.next() < rate).count() as u32;
        CounterRow {
            source_kind: "MATCH".into(),
            source_id: format!("g{n}-{days_ago}"),
            played_on: now() - chrono::Duration::days(days_ago),
            category,
            opponent: Opponent::Human,
            phase,
            opportunities: chances,
            failures,
            loss_sum: f64::from(failures) * 20.0,
        }
    }

    const FORK: Category = Category::Missed(Motif::Fork);

    fn find(all: &[Weakness], c: Category) -> &Weakness {
        all.iter().find(|w| w.category == c).unwrap()
    }

    #[test]
    fn a_player_with_a_known_high_rate_is_found_and_the_interval_covers_the_truth() {
        let mut rng = Rng(7);
        let rows: Vec<CounterRow> = (0..30)
            .map(|n| {
                game(
                    &mut rng,
                    n,
                    (n as i64) % 28,
                    FORK,
                    Phase::Middlegame,
                    3,
                    0.7,
                )
            })
            .collect();
        let all = assess(&rows, &[], now());
        let w = find(&all, FORK);
        assert!(w.state.is_weakness(), "{:?}", w.state);
        let (lo, hi) = w.interval.unwrap();
        assert!(lo <= 0.7 && 0.7 <= hi, "{lo} {hi}");
        assert_eq!(w.reference.source, ReferenceSource::Provisional);
        assert!(w.impact > 0.0);
    }

    #[test]
    fn a_small_sample_says_insufficient_data_however_bad_it_looks() {
        let rows: Vec<CounterRow> = (0..4)
            .map(|n| CounterRow {
                source_kind: "MATCH".into(),
                source_id: format!("g{n}"),
                played_on: now() - chrono::Duration::days(1),
                category: FORK,
                opponent: Opponent::Human,
                phase: Phase::Middlegame,
                opportunities: 3,
                failures: 3,
                loss_sum: 60.0,
            })
            .collect();
        let all = assess(&rows, &[], now());
        assert_eq!(find(&all, FORK).state, State::InsufficientData);
    }

    #[test]
    fn one_disastrous_game_is_never_a_weakness() {
        // 30 chances in one game, all failed, plus 30 other games with none failed.
        let mut rows = vec![CounterRow {
            source_kind: "MATCH".into(),
            source_id: "bad".into(),
            played_on: now() - chrono::Duration::days(2),
            category: Category::Accuracy,
            opponent: Opponent::Human,
            phase: Phase::Middlegame,
            opportunities: 30,
            failures: 30,
            loss_sum: 600.0,
        }];
        for n in 0..3 {
            rows.push(CounterRow {
                source_kind: "MATCH".into(),
                source_id: format!("ok{n}"),
                played_on: now() - chrono::Duration::days(3 + n),
                category: Category::Accuracy,
                opponent: Opponent::Human,
                phase: Phase::Middlegame,
                opportunities: 30,
                failures: 0,
                loss_sum: 0.0,
            });
        }
        let all = assess(&rows, &[], now());
        let w = find(&all, Category::Accuracy);
        assert!(!w.state.is_weakness(), "{:?}", w.state);
        assert_eq!(w.failing_games, 1);
    }

    #[test]
    fn a_player_at_the_reference_rate_is_not_flagged_in_nearly_every_category() {
        // Everyone fails at exactly the provisional rate. Over many categories and many players, almost none may be declared.
        let mut flagged = 0;
        let mut total = 0;
        for seed in 1..=40u64 {
            let mut rng = Rng(seed * 7919);
            let mut rows = Vec::new();
            for (k, c) in Category::all().into_iter().enumerate() {
                for n in 0..25 {
                    rows.push(game(
                        &mut rng,
                        n + k * 100,
                        (n as i64) % 29,
                        c,
                        Phase::Middlegame,
                        2,
                        provisional_rate(c),
                    ));
                }
            }
            for w in assess(&rows, &[], now()) {
                total += 1;
                flagged += usize::from(w.state.is_weakness());
            }
        }
        // 40 players x 17 categories. With false-discovery control at 10% the expected share of flagged ones among these
        // null players is far below it; a loose bound that still fails if control is missing.
        assert!(flagged * 50 < total, "{flagged} of {total} flagged");
    }

    #[test]
    fn opponent_types_are_never_mixed() {
        let mut rng = Rng(11);
        let mut rows: Vec<CounterRow> = (0..30)
            .map(|n| {
                game(
                    &mut rng,
                    n,
                    (n as i64) % 28,
                    FORK,
                    Phase::Middlegame,
                    3,
                    0.8,
                )
            })
            .collect();
        for r in &mut rows {
            r.opponent = Opponent::BotEasy;
        }
        rows.extend((0..30).map(|n| {
            game(
                &mut rng,
                100 + n,
                (n as i64) % 28,
                FORK,
                Phase::Middlegame,
                3,
                0.05,
            )
        }));
        let all = assess(&rows, &[], now());
        let easy = all
            .iter()
            .find(|w| w.opponent == Opponent::BotEasy)
            .unwrap();
        let human = all.iter().find(|w| w.opponent == Opponent::Human).unwrap();
        assert!(easy.state.is_weakness());
        assert!(!human.state.is_weakness());
    }

    #[test]
    fn enough_peers_replace_the_placeholder_and_the_label_says_so() {
        let mut rng = Rng(3);
        let rows: Vec<CounterRow> = (0..30)
            .map(|n| {
                game(
                    &mut rng,
                    n,
                    (n as i64) % 28,
                    FORK,
                    Phase::Middlegame,
                    3,
                    0.5,
                )
            })
            .collect();
        // Everyone else fails at 50%: this player is typical, not weak, although the placeholder (40%) would say otherwise.
        let peers = [PeerTotal {
            category: FORK,
            opponent: Opponent::Human,
            phase: Phase::Middlegame,
            people: 25,
            opportunities: 2000,
            failures: 1000,
        }];
        let with = assess(&rows, &peers, now());
        let w = find(&with, FORK);
        assert_eq!(w.reference.source, ReferenceSource::Peers);
        assert!((w.reference.rate - 0.5).abs() < 1e-9);
        assert!(!w.state.is_weakness());
        // Too few peers: back to the placeholder.
        let few = [PeerTotal {
            people: 3,
            ..peers[0]
        }];
        assert_eq!(
            find(&assess(&rows, &few, now()), FORK).reference.source,
            ReferenceSource::Provisional
        );
    }

    #[test]
    fn a_weakness_that_started_recently_is_emerging_and_one_that_never_stopped_is_persistent() {
        let mut rng = Rng(5);
        // Fine 31 to 90 days ago, bad in the last 30.
        let mut rows = Vec::new();
        for n in 0..25 {
            rows.push(game(
                &mut rng,
                n,
                31 + (n as i64) % 58,
                FORK,
                Phase::Middlegame,
                2,
                0.1,
            ));
        }
        for n in 0..25 {
            rows.push(game(
                &mut rng,
                100 + n,
                (n as i64) % 29,
                FORK,
                Phase::Middlegame,
                2,
                0.9,
            ));
        }
        assert_eq!(
            find(&assess(&rows, &[], now()), FORK).state,
            State::Emerging
        );

        let mut rows = Vec::new();
        for n in 0..25 {
            rows.push(game(
                &mut rng,
                n,
                31 + (n as i64) % 58,
                FORK,
                Phase::Middlegame,
                2,
                0.9,
            ));
        }
        for n in 0..25 {
            rows.push(game(
                &mut rng,
                100 + n,
                (n as i64) % 29,
                FORK,
                Phase::Middlegame,
                2,
                0.9,
            ));
        }
        assert_eq!(
            find(&assess(&rows, &[], now()), FORK).state,
            State::Persistent
        );
    }

    #[test]
    fn a_clear_recovery_is_improving_and_a_lasting_one_is_resolved() {
        let mut rng = Rng(9);
        let mut rows = Vec::new();
        for n in 0..30 {
            rows.push(game(
                &mut rng,
                n,
                31 + (n as i64) % 58,
                FORK,
                Phase::Middlegame,
                2,
                0.9,
            ));
        }
        for n in 0..30 {
            rows.push(game(
                &mut rng,
                100 + n,
                (n as i64) % 29,
                FORK,
                Phase::Middlegame,
                2,
                0.02,
            ));
        }
        let w = assess(&rows, &[], now());
        assert!(
            matches!(
                find(&w, FORK).state,
                State::Improving | State::NoTrend | State::Persistent
            ),
            "{:?}",
            find(&w, FORK).state
        );
        assert_eq!(find(&w, FORK).state, State::Improving);

        let mut rows = Vec::new();
        for n in 0..30 {
            rows.push(game(
                &mut rng,
                n,
                61 + (n as i64) % 29,
                FORK,
                Phase::Middlegame,
                2,
                0.9,
            ));
        }
        for n in 0..30 {
            rows.push(game(
                &mut rng,
                100 + n,
                31 + (n as i64) % 29,
                FORK,
                Phase::Middlegame,
                2,
                0.02,
            ));
        }
        for n in 0..30 {
            rows.push(game(
                &mut rng,
                200 + n,
                (n as i64) % 29,
                FORK,
                Phase::Middlegame,
                2,
                0.02,
            ));
        }
        assert_eq!(
            find(&assess(&rows, &[], now()), FORK).state,
            State::Resolved
        );
    }

    #[test]
    fn a_weakness_in_one_phase_only_is_situational_and_names_the_phase() {
        let mut rng = Rng(13);
        let mut rows = Vec::new();
        for n in 0..30 {
            rows.push(game(
                &mut rng,
                n,
                (n as i64) % 28,
                FORK,
                Phase::Endgame,
                2,
                0.9,
            ));
            rows.push(game(
                &mut rng,
                n + 1000,
                (n as i64) % 28,
                FORK,
                Phase::Middlegame,
                2,
                0.05,
            ));
        }
        let all = assess(&rows, &[], now());
        let w = all
            .iter()
            .find(|w| w.category == FORK && w.state == State::Situational)
            .expect("a situational weakness");
        assert_eq!(w.phase, Some(Phase::Endgame));
    }

    #[test]
    fn the_costliest_is_ranked_before_the_commonest() {
        let mut rng = Rng(17);
        let mut rows = Vec::new();
        for n in 0..30 {
            // Frequent, failed often, but cheap.
            let mut cheap = game(
                &mut rng,
                n,
                (n as i64) % 28,
                Category::Accuracy,
                Phase::Middlegame,
                30,
                0.6,
            );
            cheap.loss_sum = f64::from(cheap.failures) * 3.0;
            rows.push(cheap);
            // Rare, failed often, expensive.
            let mut dear = game(
                &mut rng,
                n + 500,
                (n as i64) % 28,
                FORK,
                Phase::Middlegame,
                2,
                0.9,
            );
            dear.loss_sum = f64::from(dear.failures) * 60.0;
            rows.push(dear);
        }
        let all = assess(&rows, &[], now());
        let a = find(&all, Category::Accuracy);
        let f = find(&all, FORK);
        assert!(a.state.is_weakness() && f.state.is_weakness());
        assert_eq!(
            a.impact > f.impact,
            all.iter().position(|w| w.category == Category::Accuracy)
                < all.iter().position(|w| w.category == FORK)
        );
    }
}
