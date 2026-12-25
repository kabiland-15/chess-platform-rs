//! `/api/v1/coach/plan`: the week's training plan, and what the person has done about it.
//!
//! The plan is made by `coach::plan::build` the first time it is asked for in a week (and not stored while there is nothing to
//! work on, so a person who imports games mid-week gets a plan then). What is done is worked out here when the plan is read:
//! puzzles solved and games played are looked up, never trusted from the client; only a review, which nothing can see, is marked by
//! the person.

use std::collections::{HashMap, HashSet};

use axum::Json;
use axum::extract::{Path, Query, State};
use chrono::{Duration, NaiveDate, NaiveDateTime, Utc};
use coach::ANALYSIS_VERSION;
use coach::counters::Category;
use coach::plan::{self, Change, Focus, Item, Kind, Mark, Plan, Rate};
use coach::ports::{CounterRow, Opponent};
use coach::weakness::{self, State as WeaknessState};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::auth::Caller;
use crate::coach_routes::{assessment, at, import_store, person, round};
use crate::dto::ErrorBody;
use crate::error::ApiError;
use crate::routes::AppState;

fn storage(e: impl std::fmt::Display) -> ApiError {
    ApiError::Storage(e.to_string())
}

/// The puzzles in a category are the person's own puzzles whose position is one of their findings in it. A puzzle's `ply` counts from
/// 0 and a finding's from 1, and both name the same game, so they are matched on the game and `ply + 1`.
type PuzzleKey = (String, String, u32);

/// Where the person's findings in a category are, across every kind of opponent.
async fn finding_keys(
    state: &AppState,
    subject: &str,
    category: Category,
    since: NaiveDateTime,
) -> Result<HashSet<PuzzleKey>, ApiError> {
    let store = state
        .coach
        .as_ref()
        .ok_or_else(|| storage("no coach store"))?;
    let mut keys = HashSet::new();
    for opponent in Opponent::ALL {
        for e in store
            .examples(subject, category, opponent, ANALYSIS_VERSION, since, 500)
            .await
            .map_err(storage)?
        {
            keys.insert((e.source_kind, e.source_id, e.ply));
        }
    }
    Ok(keys)
}

fn matches(keys: &HashSet<PuzzleKey>, p: &crate::store::PuzzleRecord) -> bool {
    keys.contains(&(p.source_kind.clone(), p.source_id.clone(), p.ply + 1))
}

fn rate_json(r: &Rate) -> Value {
    json!({
        "opportunities": r.opportunities,
        "failures": r.failures,
        "rate": r.rate.map(round),
        "interval": r.low.zip(r.high).map(|(low, high)| json!({ "low": round(low), "high": round(high) })),
    })
}

fn change_json(c: &Change) -> Value {
    let text = match c.verdict {
        plan::Verdict::NoBaseline => "There was no measured rate before the plan to compare with.".to_string(),
        plan::Verdict::TooFew => format!(
            "Too few chances since the plan began to say anything: {} so far, and at least {} are needed.",
            c.since.opportunities,
            plan::MIN_CHANCES_SINCE
        ),
        plan::Verdict::Lower => "The rate since the plan began is lower than before, and the two intervals do not overlap.".into(),
        plan::Verdict::Higher => "The rate since the plan began is higher than before, and the two intervals do not overlap.".into(),
        plan::Verdict::NoClearDifference => "No clear difference: the two intervals overlap. That does not prove there is none.".into(),
    };
    json!({
        "before": rate_json(&c.before),
        "since": rate_json(&c.since),
        "verdict": c.verdict.key(),
        "text": text,
        "notCausal": plan::NOT_CAUSAL,
    })
}

fn focus_json(f: &Focus, change: &Change) -> Value {
    let category = f.category();
    json!({
        "category": f.category,
        "title": category.map(|c| c.title()),
        "definition": category.map(|c| c.definition()),
        "opponent": f.opponent,
        "phase": f.phase,
        "state": f.state,
        "impact": round(f.impact),
        "reviewFirst": f.review_first,
        "maintenance": f.maintenance,
        "change": change_json(change),
    })
}

/// What one item asks, in words.
fn item_text(item: &Item, f: &Focus) -> String {
    let what = f
        .category()
        .map_or_else(|| f.category.clone(), |c| c.title().to_lowercase());
    let against = match f.opponent() {
        Some(Opponent::Human) => "people",
        Some(Opponent::BotEasy) => "the computer at levels 0 to 6",
        Some(Opponent::BotMid) => "the computer at levels 7 to 13",
        Some(Opponent::BotHard) => "the computer at levels 14 to 20",
        Some(Opponent::Bot) => "the computer",
        Some(Opponent::Imported) | None => "anyone",
    };
    match item.kind {
        Kind::Puzzles => format!("Solve {} of your own puzzles on: {what}.", item.target),
        Kind::Review => format!(
            "Look through your {} costliest moves on: {what}, and say what you missed each time. Mark it done when you have.",
            item.target
        ),
        Kind::Play => format!(
            "Play and finish {} games against {against}. The coach counts them once they are analysed.",
            item.target
        ),
    }
}

/// What the person's puzzles say about each category of a plan.
struct Puzzles {
    /// Solved since the plan was made.
    solved: HashMap<Category, u32>,
    /// Unsolved ones that sit on a finding in the category.
    open: HashMap<Category, Vec<String>>,
}

struct Progress {
    done: u32,
    puzzle_ids: Vec<String>,
    moves: Vec<Value>,
}

async fn item_json(
    state: &AppState,
    subject: &str,
    plan: &Plan,
    item: &Item,
    rows: &[CounterRow],
    puzzles: &Puzzles,
    since90: NaiveDateTime,
) -> Result<Value, ApiError> {
    let f = &plan.focus[item.focus.min(plan.focus.len() - 1)];
    let mut p = Progress {
        done: 0,
        puzzle_ids: vec![],
        moves: vec![],
    };
    match item.kind {
        Kind::Puzzles => {
            if let Some(c) = f.category() {
                p.done = puzzles.solved.get(&c).copied().unwrap_or(0);
                let left = item.target.saturating_sub(p.done) as usize;
                p.puzzle_ids = puzzles
                    .open
                    .get(&c)
                    .map(|v| v.iter().take(left).cloned().collect())
                    .unwrap_or_default();
            }
        }
        Kind::Play => {
            if let Some(o) = f.opponent() {
                p.done = plan::games_since(rows, o, plan.created_at);
            }
        }
        Kind::Review => {
            p.done = u32::from(item.done_at.is_some()) * item.target;
            if let (Some(c), Some(o), Some(store)) =
                (f.category(), f.opponent(), state.coach.as_ref())
            {
                let examples = store
                    .examples(subject, c, o, ANALYSIS_VERSION, since90, item.target)
                    .await
                    .map_err(storage)?;
                p.moves = examples
                    .iter()
                    .map(|e| {
                        json!({
                            "kind": e.source_kind.to_ascii_lowercase(), "id": e.source_id, "ply": e.ply,
                            "san": e.san, "bestSan": e.best_san, "grade": e.grade, "cpLoss": e.cp_loss,
                        })
                    })
                    .collect();
            }
        }
    }
    let status = if item.skipped_at.is_some() && item.done_at.is_none() {
        "SKIPPED"
    } else if item.done_at.is_some() || (item.kind.automatic() && p.done >= item.target) {
        "DONE"
    } else {
        "OPEN"
    };
    Ok(json!({
        "id": item.id,
        "kind": item.kind.key(),
        "focus": item.focus,
        "text": item_text(item, f),
        "target": item.target,
        "progress": p.done.min(item.target),
        "status": status,
        "automatic": item.kind.automatic(),
        "doneAt": item.done_at.map(at),
        "skippedAt": item.skipped_at.map(at),
        "puzzleIds": p.puzzle_ids,
        "moves": p.moves,
    }))
}

/// A plan, for the client: the focus with how it has changed, and the items with how far each is.
async fn plan_json(
    state: &AppState,
    subject: &str,
    plan: &Plan,
    now: NaiveDateTime,
) -> Result<Value, ApiError> {
    let store = state
        .coach
        .as_ref()
        .ok_or_else(|| storage("no coach store"))?;
    let rows = store
        .counters_of(subject, ANALYSIS_VERSION, plan.created_at)
        .await
        .map_err(storage)?;
    let since90 = now - Duration::days(weakness::HORIZON_DAYS);
    let categories: HashSet<Category> = plan
        .items
        .iter()
        .filter(|i| i.kind == Kind::Puzzles)
        .filter_map(|i| plan.focus.get(i.focus)?.category())
        .collect();
    let mut puzzles = Puzzles {
        solved: HashMap::new(),
        open: HashMap::new(),
    };
    if !categories.is_empty() {
        let new = state
            .store
            .list_puzzles(subject, Some("NEW"), 500)
            .await
            .map_err(storage)?;
        let done = state
            .store
            .list_puzzles(subject, Some("SOLVED"), 500)
            .await
            .map_err(storage)?;
        for c in categories {
            let keys = finding_keys(state, subject, c, since90).await?;
            puzzles.solved.insert(
                c,
                done.iter()
                    .filter(|p| {
                        p.solved_at.is_some_and(|t| t >= plan.created_at) && matches(&keys, p)
                    })
                    .count() as u32,
            );
            puzzles.open.insert(
                c,
                new.iter()
                    .filter(|p| matches(&keys, p))
                    .map(|p| p.id.clone())
                    .collect(),
            );
        }
    }
    let mut items = Vec::new();
    for item in &plan.items {
        items.push(item_json(state, subject, plan, item, &rows, &puzzles, since90).await?);
    }
    let focus: Vec<Value> = plan
        .focus
        .iter()
        .map(|f| focus_json(f, &plan::measure(f, &rows, plan.created_at)))
        .collect();
    Ok(json!({
        "id": plan.id,
        "weekStart": plan.week_start.to_string(),
        "weekEnd": (plan.week_start + Duration::days(6)).to_string(),
        "createdAt": at(plan.created_at),
        "generator": plan.generator,
        "focus": focus,
        "notes": plan.notes,
        "items": items,
        "notCausal": plan::NOT_CAUSAL,
    }))
}

#[derive(Deserialize)]
pub(crate) struct PlanQuery {
    /// The Monday of an earlier week, as `YYYY-MM-DD`.
    week: Option<String>,
}

#[utoipa::path(
    get, path = "/api/v1/coach/plan", tag = "Coach", security(("bearer" = [])),
    summary = "This week's training plan",
    description = "Made the first time it is asked for in a week (weeks start on Monday, UTC), from the weaknesses the coach has measured: at most three, by what they cost you, each with up to three kinds of exercise (your own puzzles on that pattern, a review of your own costliest moves in it, and a couple of games against the kind of opponent it showed up against), seven items at most. Puzzles solved and games played are counted from what happened since the plan was made; a review is marked by you. Each focus shows the rate in its category **before** the plan and **since**, each with its interval and number of chances, and says whether they differ clearly; it never says the plan caused a change. The only adaptation the plan makes: a weakness that stays PERSISTENT for two plans in a row starts its week with a review instead of more puzzles, and says so. With nothing to work on there is no plan (`plan` is null and `reason` says why), and nothing is stored, so a plan can appear later in the week. `week=YYYY-MM-DD` (a Monday) reads an earlier plan and makes none.",
    params(("week" = Option<String>, Query, description = "The Monday of an earlier week, to read that plan.")),
    responses(
        (status = 200, description = "The plan, or no plan and why."),
        (status = 400, description = "`week` is not a Monday in YYYY-MM-DD form.", body = ErrorBody),
        (status = 401, description = "Not signed in.", body = ErrorBody),
        (status = 404, description = "No plan for that earlier week.", body = ErrorBody),
        (status = 409, description = "The coach is off, the server runs with sign-in off or without a database.", body = ErrorBody),
        (status = 503, description = "The database could not be reached.", body = ErrorBody),
    )
)]
pub(crate) async fn current(
    State(state): State<AppState>,
    caller: Caller,
    Query(q): Query<PlanQuery>,
) -> Result<Json<Value>, ApiError> {
    let who = person(&caller)?;
    let store = import_store(&state)?;
    let now = Utc::now().naive_utc();
    let this_week = plan::week_start(now.date());
    if let Some(w) = q.week.as_deref() {
        let day = NaiveDate::parse_from_str(w, "%Y-%m-%d")
            .ok()
            .filter(|d| plan::week_start(*d) == *d)
            .ok_or_else(|| ApiError::Validation(vec!["week: a Monday as YYYY-MM-DD".into()]))?;
        let found = store
            .plan_of(&who.subject, day)
            .await
            .map_err(storage)?
            .ok_or_else(|| ApiError::NotFound("You have no plan for that week.".into()))?;
        return Ok(Json(
            json!({ "plan": plan_json(&state, &who.subject, &found, now).await? }),
        ));
    }
    if let Some(found) = store
        .plan_of(&who.subject, this_week)
        .await
        .map_err(storage)?
    {
        return Ok(Json(
            json!({ "plan": plan_json(&state, &who.subject, &found, now).await? }),
        ));
    }

    // None yet this week: make one from what the coach has measured.
    let none = |reason: &str| {
        Json(json!({ "plan": null, "weekStart": this_week.to_string(), "reason": reason }))
    };
    let Some((weaknesses, _)) = assessment(&state, &who.subject).await? else {
        return Ok(none("The coach is not running."));
    };
    let previous = store
        .plans_before(&who.subject, this_week, 3)
        .await
        .map_err(storage)?;
    let since90 = now - Duration::days(weakness::HORIZON_DAYS);
    let wanted: HashSet<Category> = weaknesses
        .iter()
        .filter(|w| {
            !matches!(
                w.state,
                WeaknessState::InsufficientData
                    | WeaknessState::NoWeakness
                    | WeaknessState::Resolved
            )
        })
        .map(|w| w.category)
        .collect();
    let mut open_count: HashMap<Category, u32> = HashMap::new();
    if !wanted.is_empty() {
        let new = state
            .store
            .list_puzzles(&who.subject, Some("NEW"), 500)
            .await
            .map_err(storage)?;
        for c in wanted {
            let keys = finding_keys(&state, &who.subject, c, since90).await?;
            open_count.insert(c, new.iter().filter(|p| matches(&keys, p)).count() as u32);
        }
    }
    let new_id = || uuid::Uuid::new_v4().to_string();
    let open = |c: Category| open_count.get(&c).copied().unwrap_or(0);
    let made = plan::build(&plan::Inputs {
        subject: &who.subject,
        now,
        weaknesses: &weaknesses,
        previous: &previous,
        puzzles_open: &open,
        new_id: &new_id,
    });
    let Some(made) = made else {
        return Ok(none(
            "Nothing stands out to work on yet. A pattern needs at least 20 chances, 5 mistakes in 4 different games, and has to stand out from chance; import games or keep playing and the plan appears when one does.",
        ));
    };
    if !store.save_plan(&made).await.map_err(storage)? {
        // Another request made this week's plan first: show that one.
        if let Some(found) = store
            .plan_of(&who.subject, this_week)
            .await
            .map_err(storage)?
        {
            return Ok(Json(
                json!({ "plan": plan_json(&state, &who.subject, &found, now).await? }),
            ));
        }
    }
    Ok(Json(
        json!({ "plan": plan_json(&state, &who.subject, &made, now).await? }),
    ))
}

async fn mark(
    state: &AppState,
    caller: &Caller,
    id: &str,
    mark: Mark,
) -> Result<Json<Value>, ApiError> {
    let who = person(caller)?;
    let store = import_store(state)?;
    let now = Utc::now().naive_utc();
    // Only the item's kind decides whether it may be ticked by hand, so look at it first: an item that is not the person's is 404.
    let kind = store
        .item_kind(&who.subject, id)
        .await
        .map_err(storage)?
        .ok_or_else(|| ApiError::NotFound("You have no plan item with that id.".into()))?;
    if mark == Mark::Done && kind.automatic() {
        return Err(ApiError::Conflict(
            "The coach checks this one itself: it is done when the puzzles are solved or the games are played.".into(),
        ));
    }
    if !store
        .mark_item(&who.subject, id, mark, now)
        .await
        .map_err(storage)?
    {
        return Err(ApiError::NotFound(
            "You have no plan item with that id.".into(),
        ));
    }
    Ok(Json(json!({
        "id": id,
        "status": if mark == Mark::Done { "DONE" } else { "SKIPPED" },
    })))
}

#[utoipa::path(
    post, path = "/api/v1/coach/plan/items/{id}/done", tag = "Coach", security(("bearer" = [])),
    summary = "Say you have done a review item",
    description = "Only a review can be ticked by hand: nothing can see you look at your moves. Puzzles and games are counted by the coach, so for them the answer is 409.",
    params(("id" = String, Path, description = "The item's id from the plan.")),
    responses(
        (status = 200, description = "Marked."),
        (status = 401, description = "Not signed in.", body = ErrorBody),
        (status = 404, description = "You have no such item.", body = ErrorBody),
        (status = 409, description = "The coach checks this item itself, or the coach is off.", body = ErrorBody),
    )
)]
pub(crate) async fn done(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    mark(&state, &caller, &id, Mark::Done).await
}

#[utoipa::path(
    post, path = "/api/v1/coach/plan/items/{id}/skip", tag = "Coach", security(("bearer" = [])),
    summary = "Skip a plan item",
    description = "Leaves the item out. Skipping is undone by doing the item (a review is marked done, puzzles and games are counted again), and nothing is held against you: it just shows as skipped.",
    params(("id" = String, Path, description = "The item's id from the plan.")),
    responses(
        (status = 200, description = "Skipped."),
        (status = 401, description = "Not signed in.", body = ErrorBody),
        (status = 404, description = "You have no such item.", body = ErrorBody),
        (status = 409, description = "The coach is off.", body = ErrorBody),
    )
)]
pub(crate) async fn skip(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    mark(&state, &caller, &id, Mark::Skip).await
}
