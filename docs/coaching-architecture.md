# Chess Intelligence and Personalized Coaching: investigation and architecture proposal

> The migration files this document names (`0003`…`0008`) have since been folded into one, `0001_init.sql`. The tables are
> the same ones, with BIGINT keys; see [schema.md](schema.md).

Status: **proposal; phases 1 and 2 are implemented (see "Phase 1 as built" and "Phase 2 as built" at the end).** Steps 1 to 3 of the brief. Every statement under "What the repository
contains" was checked in the code; anything that is an estimate or comes from memory is marked as such.

---

## 1. What the repository contains (verified)

### Structure

| Part | What it is |
|---|---|
| `crates/chess-core` | Rules on top of `shakmaty`: FEN, UCI, SAN, legality, results, move grading. A string API (`Position::from_fen`, `play`, `legal_moves`, `san_line`). It does **not** expose attack or defender maps. Grading constants: good < 50 cp, inaccuracy < 100, mistake < 200, blunder above (`score.rs`). |
| `crates/engine` | Stockfish over UCI. `EngineLanes`: three separate processes, `Play` (1 thread), `Analysis` (default 2 threads), `Review` (1 thread). Each has its own queue and a `Busy` error when it cannot start in time. |
| `crates/server` | axum 0.8, sqlx 0.8 with MySQL 8, `Store` trait with `MemoryStore` and `MySqlStore` and **one shared contract test** (`tests/store.rs`), utoipa docs, `logbook` logging, `iam-client` for sign-in. Tests use a `ScriptedEngine`. |

Config comes from `CHESS_*` environment variables (`config.rs`). `main.rs` already has a sub-command precedent
(`chess-server migrate`).

### What a game is

* Two tables. `games`: a person against Stockfish (`PLAY`) and analysis boards (`SANDBOX`). `matches`: two people.
* Moves are a JSON list `[{u, s, c}]` (UCI, SAN, an optional grade). Positions are **replayed** from `start_fen`; no FEN
  per ply is stored.
* A match has `status` (`FINISHED`, `ABORTED`, ...) and `finished_at`. A game against Stockfish has **no end of its own**:
  the puzzle job treats it as finished after 30 idle minutes (`GAME_IDLE_MINUTES`).
* People are only a `subject` string from the IAM service (`VARCHAR(128)`, case-sensitive collation). **There is no users
  table, no registration code, and no rating system** in this repository (searched for `elo`, `rating`, `glicko`).
  Registration belongs to the separate `iam-rs` service.
* **No move carries a timestamp.** A match stores the two clocks at the moment of the last write, not per move. Games
  against Stockfish have no clocks at all.
* **No PGN import.** The only PGN-related code is the result string.

### What analysis exists today, and what is thrown away

* **Automatic review** (`review.rs`): searches every position of an open game at a fixed depth on the `Review` lane and keeps
  the results **in memory** (`GameSnapshot.evals`, capped at `MAX_REVIEWED_POSITIONS`). Nothing is written to MySQL.
  The stored `c` grade is only set by a manual analysis.
* **After a match** the player can open an analysis board copy of it (`POST /matches/{id}/review`), which is refused while the
  match is running ("looking at engine moves during a match would be cheating"). That guard already exists.
* **The nightly puzzle job** (`puzzles.rs`), per person, once a day (claimed with one conditional `UPDATE` on `puzzle_runs`):
  * takes at most `games_per_run = 5` unscanned games from the last `SCAN_WINDOW_DAYS = 30`, at least 8 plies;
  * **pass one**: for every move of the person's after the first 6 plies, searches the position before (1 line) and after at
    `depth - 2 = 10`, which gives the cost of each move;
  * **pass two**: the worst `per_day * 2` suspects at depth 12 with 3 lines;
  * drops positions that were already lost (< -350), where the person still stood well (> +500), forced moves,
    ambiguous answers; keeps at most 5 puzzles;
  * **stores only the puzzles and a per-game "scanned, found N" row.** The pass-one scores are computed and discarded.
* The puzzle job uses `Lane::Review`, **the same process the live review of every open game uses**.

### Infrastructure

* **No job queue.** The "job infrastructure" is a `tokio::spawn` loop in the server process (tick every 300 s). Safety comes
  from the database claim. There are no retries with back-off, no dead letters, no priorities, no backpressure other than
  "engine busy, wait 2 s, up to 15 times", and no checkpoints (a failed run is released and starts over).
* **No rate limiting** anywhere in the server (searched for it).
* Live matches run as tasks inside one server process (clocks, WebSockets). A crash of that process ends every live match
  until it restarts (`README`, "Scaling").
* No HTTP client in the `server` crate, but `reqwest 0.12` (rustls) is already in `Cargo.lock` through `iam-client`.
  No ML crate. `shakmaty` is a dependency of `chess-core` only.
* Throughput is **not measured** (README says so). `chess-engine.log` records every search time.

### Conventions to follow

`/api/v1` JSON; errors `{status, message, reasons}`; `ApiJson<T>` with `Validate`; signed-in routes use `Caller`; the docs
reference lists endpoints without schemas; per-person tables are keyed by `subject`; each new table comes with a `Store`
method, a `MemoryStore` implementation and a contract test; permanent numeric catalogues (the settings bit layout is the
precedent); `logbook::job!` and `branch!` for logging.

---

## 2. What this means for the brief (critical points)

1. **"Reuse the existing analysis data" is mostly not possible yet.** Nothing is persisted except puzzles. The first piece of
   real work is to start *keeping* evaluations. The puzzle table cannot stand in for them: its filters are deliberately lossy
   (no opening, no already-lost, no still-winning positions), while "failure to convert a winning position" needs exactly
   the positions the puzzle job drops.
2. **Analysis belongs to a game, not to a person.** In a match both players share the same evaluations, so storing per
   `(game, analysis_version)` halves the work for 1v1 games. `puzzle_scans` is per person and cannot be reused for this.
3. **Time management cannot be answered from existing data** (no per-move time). It needs a new field captured from now on;
   old games will never have it.
4. **"A player with 300 games" is unrealistic on this platform without history import**, and most early games are against
   Stockfish at different skill levels. Mistake rates against a level-1 bot and against a friend are not the same
   population: **every statistic must be stratified by opponent type**, or a player who mostly beats Robin will look
   "strong" and one who plays level 20 will look "weak".
5. **Not everything in the brief can be detected reliably.** Tactical motifs (fork, pin, skewer, discovered attack, hanging
   piece, back rank, missed mate) can be detected from the engine's principal variation with rules. "Poor space
   management", "incorrect plans", "weak squares", "poor opening preparation" cannot be labelled as *mistakes* without
   inventing causes. They are proposed as measured *features* (castling ply, queen moves in the first 10 moves, pawn-structure
   counts, ply where the player left known theory) shown as descriptive statistics, never as "you made a planning error".
6. **Average centipawn loss is a poor main metric.** Losing 100 cp when already +900 is not a mistake. The coach should
   grade by the change in **win probability** (a logistic of the evaluation), and keep centipawns only where it must match the
   puzzle job's thresholds.
7. **No Elo exists, so "current playing strength" must not be an Elo estimate.** Show accuracy and its interval, split by
   opponent type. Mapping accuracy to a rating without calibration data would be made-up precision. This also satisfies "keep
   coaching outputs separate from rating calculations": there is nothing to keep apart, and the coach will not write to anything a
   rating system could later read.

---

## 3. Proposed architecture

### 3.1 Decision: modular monolith, with the heavy work in a second *process* of the same binary

| Option | Verdict |
|---|---|
| A. Module inside the server | Rejected for the *analysis*: Stockfish work and live matches would share a process whose crash ends live games. Fine for read APIs. |
| **B. Background worker, same deployment** | **Chosen**, as a sub-command of the existing binary (`chess-server worker`), like `migrate`. A second systemd unit on the same machine with its own CPU quota. No new infrastructure. |
| C. Independent microservice | Rejected now. One MySQL, one machine, one team; it would add a network contract, a second deploy and distributed consistency for no benefit that B does not give. |
| D. Hybrid, independently scalable parts | Reached **by growing B**, not built up front: because the worker pulls jobs from the database, a second worker on another machine needs no code change. |

Comparison on the requested criteria:

| Criterion | A in-server | B worker process | C microservice |
|---|---|---|---|
| Fits current architecture | Yes | Yes (`migrate` precedent) | No (new contract) |
| Failure isolation from live games | None | Process-level | Full |
| Stockfish CPU/memory isolation | Shared quotas only | Own unit, `CPUQuota` | Own host |
| Data consistency | One DB, transactions | One DB, transactions | Two writers or an API; eventual |
| Deployment complexity | None | One more unit file | Pipeline, config, versions, auth between services |
| Operational cost | Lowest | Lowest | Highest |
| Independent scaling | No | Add workers (same DB queue) | Yes |
| Maintainability | Risk of coupling | Needs the boundary below | Boundary enforced by the network |

**Extract to a separate service only when one of these holds** (all measurable from existing logs plus the new queue
metrics):

1. the worker needs hardware the game server should not have (a GPU for model inference, a fleet of cores) and a second *machine*
   running the same `worker` command no longer suffices;
2. sustained backlog: the age of the oldest `P0`/`P1` job stays above 24 hours for 3 days while all workers are saturated;
3. live-play isolation fails even with process separation and a CPU quota: play-queue `503`s or move latency (from
   `chess-access.log`) degrade in the hours the worker runs;
4. a different team or release cadence needs to own the coach;
5. a compliance requirement keeps coaching data or LLM traffic out of the game server's trust zone.

### 3.2 Module boundaries

A new library crate, `crates/coach`, with **no I/O of its own**. Everything it needs comes through traits, so the same code runs
in the worker, in tests, and later in a separate service.

```
crates/coach
  analysis        ChessAnalysis        walks a game, asks an `EvalSource`, produces PlyEval list
  classify        MistakeClassification  features + motif detectors -> Finding { tags, confidence, evidence }
  intelligence    PlayerIntelligence   counters -> weakness statistics, states (pure functions)
  behavior        BehavioralAnalysis   style / repertoire / performance statistics
  plan            CoachingRecommendation weakness list -> weekly plan, progress measurement
  explain         AIExplanation        FactPack builder, LlmProvider trait, citation verifier
  ports           traits: EvalSource, CoachStore, Clock, LlmProvider, JobQueue
```

* `EvalSource` is implemented in `server` over `ChessEngine` (a new `Lane::Coach`, below) and by a table-driven fake for tests.
* `CoachStore` is a **new trait**, not more methods on `Store` (already ~25 methods, and every method needs a memory
  implementation, a `Flaky` test wrapper and a contract test). It follows the same pattern: `MemoryStore` + `MySqlStore` +
  one contract test.
* `chess-core` gains a small, tested **attack/defender API** (squares attacking a square, ray/line queries, piece values)
  backed by `shakmaty`'s attack tables. Motif detectors need it, and the string-only API cannot supply it.
* The puzzle code is **not edited in phases 1 to 3**. Coach discovery never reads or writes `puzzle_*` tables.

### 3.3 Engine capacity

Add `Lane::Coach` with its own Stockfish process (1 thread, small hash). Reason: the puzzle job and the live review of
every open game already share `Lane::Review`; adding thousands of coach searches there would delay the board's automatic
scores. The coach worker owns the `Coach` lane only; the server process starts none, so a server without a worker spends nothing.

### 3.4 Data flow

```
 live play (unchanged)                         worker process (new)
 ---------------------                         --------------------
 matches / games tables  ---- finished ---->   [discover] anti-join on finished games without analysis
        |                                            |   enqueue job (idempotent key)
        |                                            v
        |                                      [coach_job]  DB queue, lease, priority, retry, dead
        |                                            |
        |                                            v
        |                                      analyze_game  --EvalSource--> Stockfish (Lane::Coach)
        |                                            |   evals stored with depth + engine + version
        |                                            v
        |                                      classify_game  (no engine for most; deeper search only for flagged moves)
        |                                            |   findings + tags + per-game counters, ONE transaction
        |                                            v
        |                                      refresh_profile(subject)  coalesced per person per day
        |                                            |   weaknesses (recomputed from counters), style, snapshot
        |                                            v
        |                                      weekly: build_plan(subject), build_report(subject)
        v
 server API  /api/v1/coach/...   <---- reads only ----  coach_* tables
        |
        +--> POST /coach/ask --> FactPack (deterministic) --> LlmProvider --> verify citations --> answer
```

Properties that make it safe:

* **Discovery is pull-based and read-only against live tables**, like `users_due` in the puzzle job. No hook is added to the
  move path, so live games cannot be slowed by the coach.
* **Idempotency by construction.** A job has a unique key such as `analyze:MATCH:<id>:v3`. Per-game counters are written with
  *replace* semantics in the same transaction as the findings. Aggregates (`coach_weakness`) are **recomputed from the
  counters**, never incremented, so a retry or a double delivery cannot double count.
* **Checkpoints:** `analyze_game` stores the evaluations found so far every few plies in the job row; a retry resumes there.
* **Retries and dead letters:** exponential back-off with jitter, 5 attempts, then `DEAD` with the last error (visible in
  `/health` as a count, never as a failure of the server). An unreadable game is marked `SKIPPED` with a reason, as the puzzle job
  already does.
* **Priorities:** P0 a game finished in the last hour, P1 the last week, P2 backfill, P3 reports. The worker takes the
  highest priority first and never lets P2 starve P0.
* **Backpressure:** discovery stops enqueuing when the pending backlog passes a limit, backfill is capped per person per day,
  and the worker pulls a job only when its engine queue has room (the existing `EngineError::Busy`).
* **Concurrency:** `CHESS_COACH_WORKERS` (default 1) equals the number of coach engine processes; CPU is bounded by thread count
  and the unit's `CPUQuota`.

### 3.5 Analysis method (cost-aware)

* **One search per position, shared by both sides.** The cost of a move is `eval(before)` (from the mover's point of view) minus
  the value after it, and the value after it is the next position's search. The search also gives the engine's best move. So
  a game of N plies costs about N searches, not 2 per move per player. Depth 12, 1 line (matches the puzzle job's confirm depth).
* **A deeper second look only where it pays:** moves with a loss above the "good" threshold get a 3-line search at higher depth,
  and the **null-move threat search** (below). Bounded per game.
* **Position cache for repeats**: early positions repeat across games, so a shared `(position key, depth)` cache for the
  first ~16 plies saves a large fraction in the opening. This is an optimisation for phase 2, not a day-one requirement.
* **Everything is stamped** with `analysis_version`, depth and engine name, so a change of depth or engine marks old rows
  stale and they are redone lazily, oldest value first.
* **Cost estimate (to be replaced by a measurement):** CPU time per game ≈ plies × seconds per search. If a depth-12 search takes
  `t` seconds on one thread, 80 plies cost `80·t`. With an *assumed* 0.1 s that is 8 s per game, so 300 games are 40 minutes of one
  core per person, and 1,000 people with 300 games each would be about 28 core-days. That is why a backfill is capped (see phases)
  and why the real `t` must be read from `chess-engine.log` before anything is promised.

### 3.6 Mistake classification

A **finding** is one of the player's moves worth recording (loss in win-probability above a threshold, or a tactical
opportunity ignored). A finding has several **tags**; each tag has a *score from 0 to 100* and *evidence*. The score is a
rule-based confidence, **not a calibrated probability**, and the UI says "evidence strength".

Detection uses only: the engine's evaluations and principal variations, legal moves, material changes, and attack and
defence relations from `chess-core`.

| Tag family | How it is detected (evidence) |
|---|---|
| Missed mate | Engine best line is a forced mate and the played move left it. Strong. |
| Hanging / unprotected piece | After the played move a piece of the mover is attacked and not defended enough (SEE-style exchange count), **and** the engine's reply captures it. Both conditions must hold. |
| Back-rank | A mate or decisive win delivered along the back rank against a king boxed by its own pawns, present in the PV. |
| Fork, pin, skewer, discovered attack, double attack | Applied to the **punishing or missed move in the engine PV**: does it attack two valuable targets, run a ray through a piece to a more valuable one, or unmask a line. Reimplement from the published descriptions; the open-source `lichess-puzzler` tagger is, to my knowledge, AGPL-licensed, so **do not copy its code** without checking the licence. |
| Deflection, decoy, removal of the defender | Only when the PV shows the defending piece being forced or captured and the target then falling within the line. Low base rate; many positions will correctly remain untagged. |
| Overlooked opponent threat | **Null-move search**: if it were the opponent's turn in the position before the played move (when not in check), does the evaluation collapse? If yes, a threat existed; if the played move did not address it, tag "ignored threat". This is the defensible way to measure "failure to recognise a threat". |
| Failure to convert / to hold | Evaluation was above +300 (or below -300 for "to hold") and the result or later evaluation reversed. Needs a known result, so unfinished games are excluded. |
| Phase | By material and ply: opening, middlegame, endgame. Endgame sub-type (rook, minor piece, pawn) by material. |
| Features, not mistakes | Castling ply, early queen moves, development count at move 10, pawn islands, king in centre at move 15, the ply at which the game left a bundled opening table. Reported as statistics. |
| Unclassified | A large loss with **no** tag stays "unclassified". The system will not invent a motif to fill the gap (brief, section 3, last paragraph). |

**Validation of the classifier** uses the Lichess puzzle database, which carries theme tags (fork, pin, skewer, hanging piece,
back-rank mate, and so on) and, to my knowledge, is released under CC0 (confirm before bundling): run the detectors on its
positions and report **precision and recall per tag**. Detectors that do not reach an agreed precision stay off in the product.

### 3.7 Recurring weaknesses, statistically

For each category *c*:

* **Opportunity** (denominator): a position where *c* was relevant, defined by a predicate that does not depend on the player
  failing. Examples: "a tactic existed for the mover" = the best move beats the second-best by more than a margin;
  "a piece of mine was attacked" = at least one own piece attacked at the start of my turn; "I stood clearly better" = evaluation
  above +300 for me.
* **Failure** (numerator): within those opportunities, the played move lost more than a threshold of win probability.
* **Rate** = failures / opportunities, with a **Wilson 95% interval**. Both numbers and the interval are always returned.

A weakness is declared only if **all** hold: at least 20 opportunities, at least 5 failures, failures in at least 4 different
games (one disastrous game is not a pattern), and the interval's lower bound above a reference rate (peer baseline when enough
people exist, otherwise a fixed provisional threshold labelled as provisional). Below that, the state is **INSUFFICIENT_DATA**
and the dashboard shows "not enough games yet", never a guess.

States, computed by comparing recent (30 days, exponentially weighted) with the earlier period:

| State | Rule |
|---|---|
| EMERGING | Recent rate clearly above earlier, and earlier had enough data to say it was fine. |
| PERSISTENT | Elevated in both periods. |
| IMPROVING | Recent rate clearly below earlier; intervals separate. |
| SITUATIONAL | Elevated only under one context (colour, opponent type, phase, material situation); found by conditioning, with **false-discovery-rate control** (Benjamini-Hochberg) because many categories × contexts will otherwise produce spurious "patterns". |
| RESOLVED | Below threshold for two consecutive windows. |

Ranking uses **impact = opportunity frequency per game × failure rate × average loss**, so a rare but costly weakness is not
buried under a frequent harmless one. Each weakness keeps 30/60/90-day rates, the number of games and occurrences, average loss,
and pointers to representative findings with the engine's better continuation.

**Context stratification** (opponent type: human, bot level bucket; colour; time control) is part of every key. Counters
store the context so recomputation never needs to scan moves.

### 3.8 Playing style

Only descriptive statistics with a sample size and an interval, each with a stored formula: score per colour (Wilson),
opening repertoire (via a bundled opening table; the Lichess openings dataset is, to my knowledge, CC0, to be confirmed),
conversion rate (reached +300 → won), resilience (reached -300 → drew or won), phase accuracy, sharp-versus-quiet performance
(accuracy in positions where the best move is a capture or check, against the rest, as a *difference* with an interval),
trade tendency (captures and queen-trade ply), castling timing, game length. Windows decay (half-life about 30 games), so the
profile follows the player. **No single "aggression score"** is proposed: any one number would need a justification this data
cannot give. If the user wants one, it should be defined explicitly first.

### 3.9 Machine learning: comparison and recommendation

| | A. Rules + statistics | B. Traditional ML | C. Hybrid |
|---|---|---|---|
| Accuracy / reliability | Exact on what it defines; limited to what rules can express | Only as good as labels; on small data it overfits and looks confident | A for facts, B for ranking suggestions |
| Training data | None | Thousands of players with dozens of analysed games each, plus *outcome labels* (did a training item help?) | Same as B for the ML part |
| Compute | Light (the engine dominates) | Training offline, cheap inference | A + B |
| Infrastructure | None | Feature store, training job, model registry, evaluation | All of B |
| Maintenance | Thresholds and detectors | Drift, retraining, versioning | Both |
| Explainability | Full: every number has a definition and evidence | Partial (feature importances) | Explanations stay with A |
| Small populations (hundreds) | Works | Not meaningful | Works through A |
| Large populations | Works; ranking gets cruder | Becomes useful for cross-player questions | Best |

Recommendation: **A now.** The user population is small, there are no outcome labels, and the brief itself prefers explainable
over impressive. ML is gated: reconsider when there are roughly several thousand active players with at least 50 analysed games
*and* a plan-follow-up outcome measured long enough to learn from, and then only for two narrow jobs: ranking which exercise type
tends to help, and finding player clusters. Predicting "where you will err" is better served by a plain conditional-rate table. The
plan/outcome tables carry a `model_version` column from the start so this can be added without reshaping.
"Did the player improve after the plan" is **observational**; the product must say so and show the before/after with intervals,
the number of games, and any change in opponent mix, not claim the plan caused it.

### 3.10 Coaching plan

Rule-based and deterministic: take the top weaknesses by impact (at most three at a time), and map each category to exercise
types (puzzles filtered by category, replay of the player's own findings, focused games against a bot level, a review session).
Puzzles for a category come from the existing `puzzles` table (tagged by a join table `coach_puzzle_tag`, so the table the daily job
owns is not changed) and from the player's findings. Weekly plan = seven items drawn from the current weaknesses, regenerated each
week; an item is done when the underlying attempt exists (a puzzle solved, a game played, a finding reviewed). If a weakness stays
PERSISTENT after two plans, change the exercise mix and say so; when it becomes IMPROVING for two windows, lower its priority.

### 3.11 Natural-language coach

* The LLM sits behind `LlmProvider` (async trait, one adapter per vendor, selected by configuration, a fake for tests). It
  receives a **FactPack** built by deterministic code from the database: only facts relevant to the question (top weaknesses with
  numbers, specific findings with `game`, `ply`, SAN, evaluation before and after, the engine's better move).
* The model must answer in a structured form where each claim cites fact ids. The server **verifies** before showing anything:
  every cited id exists, every move in SAN and every evaluation number in the text appears in the fact pack, otherwise the sentence is
  removed or the answer regenerated once, else the app returns the plain facts. Each cited position links to `game id + ply`.
* **When it is called:** only for a typed question, or an optional weekly summary. Never per move, never in the nightly job.
  The weekly report has a template version that works with no LLM at all.
* **Limits:** per-person token bucket (in-process) plus a daily request and token quota stored in the database (the server can
  run several instances), a cap on question length, answer caching keyed by fact-pack hash and question, no free-form engine access.
* **Privacy decision for the user:** sending a player's game facts to an external provider is a data-sharing choice. It should be
  opt-in per person, off by default, and the provider chosen by you.
* **Cost method:** tokens/day = DAU × questions per user per day × (system prompt + fact pack + question + answer tokens). A typical
  assumption to replace with measurements: 0.8k + 2k + 0.1k in, 0.4k out. Multiply by the provider's price per million tokens.
  Add one summary per active user per week if enabled. The fact pack size is the dominant lever, so it is capped.

---

## 4. Database changes (all new; existing tables untouched)

Design rules: new tables prefixed `coach_`; **no copy of moves or FENs** (positions are replayed); permanent numeric ids for categories
(same discipline as the settings bit layout); every derived row carries `analysis_version` / `classifier_version` / `stats_version`.

| Table | Purpose | Key and indexes |
|---|---|---|
| `coach_job` | The queue: `kind`, `dedupe_key` (unique), `subject`, `priority`, `status` (PENDING, RUNNING, DONE, RETRY, DEAD, SKIPPED), `attempts`, `run_after`, `lease_until`, `locked_by`, `checkpoint` JSON, `last_error` | UNIQUE `dedupe_key`; `(status, priority, run_after)` for `SELECT … FOR UPDATE SKIP LOCKED` (MySQL 8) |
| `coach_game_analysis` | One row per game and analysis version: status, depth, engine, plies, `evals` JSON (score, best move, depth per ply), analysed_at, whether the result is known | PK `(source_kind, source_id, analysis_version)` |
| `coach_finding` | One row per notable move of a player: ply, side, phase, win-probability loss, eval before/after, severity, opponent type, `played_on` | PK id; `(subject, played_on)`; `(source_kind, source_id)` |
| `coach_finding_tag` | Normalised tags: `(finding_id, category)`, score 0-100, `evidence` JSON (squares, pieces, SAN line) | PK `(finding_id, category)`; `(category, finding_id)` |
| `coach_category` | Catalogue: permanent `SMALLINT` code, family, name, definition, detector version | PK code |
| `coach_game_count` | Per person, game and category: `opportunities`, `failures`, `loss_sum`, context, `played_on` | PK `(subject, source_kind, source_id, category, context)`; `(subject, category, played_on)` |
| `coach_weakness` | The derived result: counts, rate, interval, recent/earlier rate, state, impact, `stats_version` | PK `(subject, category, context)` |
| `coach_style` | Style statistics per person and window with `n` and interval | PK `(subject, trait, window)` |
| `coach_snapshot` | Weekly/monthly performance snapshots (JSON metrics) | PK `(subject, period, period_start)` |
| `coach_plan`, `coach_plan_item` | Plans and items with status, done_at and the finding/puzzle they point at | PK ids; `(subject, week_start)` |
| `coach_puzzle_tag` | Category tags for the existing puzzles | PK `(puzzle_id, category)` |
| `coach_ai_usage` | Per person per day: requests and tokens, for quotas and cost tracking | PK `(subject, day)` |

Backward-compatible change to stored games: an optional per-move think time (`t`, milliseconds) in the moves JSON, ignored when
absent (the move record already skips empty optional fields). Without it the time-management questions stay unanswerable.

**Scale:** per-game evaluation JSON is about 2 KB, so a million games is about 2 GB; findings are about 6 to 10 per game; counters are a
few dozen per game and person. Dashboard queries read `coach_weakness`/`coach_snapshot` (point reads) and aggregate
`coach_game_count` over date ranges by its index, never scanning moves. Raw evaluations can be pruned after a retention window
(configurable); counters and findings stay. If a table passes hundreds of millions of rows, partition `coach_game_count` and
`coach_finding` by year.

---

## 5. API contract (draft)

All routes under `/api/v1/coach`, signed-in only, **no `subject` parameter ever**: the person comes from the token, so no one can ask for
another person's data. Every number is an object `{value, n, interval, window, definition}`. Errors keep the existing shape.

| Route | Returns |
|---|---|
| `GET /coach/status` | How many games are analysed of how many exist, backlog position, which analysis version. Lets the page say "based on 42 games". |
| `GET /coach/overview` | Accuracy by opponent type with intervals, strongest and weakest skills, top repeated mistakes, recent improvements. |
| `GET /coach/weaknesses`, `GET /coach/weaknesses/{category}` | Rates, state, 30/60/90-day windows, games affected, representative findings with the better continuation and `gameId`/`ply` links. |
| `GET /coach/style` | The style statistics, each with `n` and interval. |
| `GET /coach/plan`, `POST /coach/plan/items/{id}/skip` | Today's items, the week, completion, measured change. |
| `GET /coach/reports/{week}` | The weekly report (template, optional LLM wording). |
| `GET /coach/games/{kind}/{id}/findings` | Findings of one finished game (404 for anyone else's game or an unfinished one). |
| `POST /coach/ask` | Rate-limited question; answer with verified citations. |
| `GET /coach/metrics` | The definition of every metric the dashboard shows. |

## 6. Fair play and security

* Findings and answers exist only for games that are **finished** (match `FINISHED`, or a bot game past the idle window); enforced in
  the query and covered by a test per route. The `ask` fact pack never includes an open game.
* Engine input is never user text: FENs come from replaying stored, validated moves; `ask` can only reach engine results already stored.
  No new endpoint accepts a FEN or PGN. (A history **import** would add that attack surface; see open decisions.)
* Own data only: every query is keyed by the token's subject; the worker reads other people's games only to analyse them and
  writes results under each participant's own subject.
* No HTTP surface for the worker: it talks to the database only, so there is no internal API to protect. Stockfish for the coach is a
  separate process with the same resource limits as the existing lanes.
* Rate limits: none exist today, so add an in-process token bucket and the database-backed daily quota for `ask` first.
* Coaching output is stored in `coach_*` only; nothing reads from it to decide results or matchmaking.

## 7. Observability and errors

* `logbook::job!(…, "coach", …)` with one run id per job (the puzzle job's pattern) and `branch!` for decisions that matter
  (why a game was skipped, why a tag was rejected).
* Metrics (log lines now, an endpoint later): queue depth by priority, age of the oldest pending job, jobs by status, seconds of
  engine time per game, engine-busy ratio, tags found per family, LLM latency and tokens per request.
* `/health` gains a `coach` object (worker heartbeat, backlog, dead jobs). A stalled coach reports **degraded** and never makes the
  server unhealthy.
* Errors reuse `ApiError`; worker errors are `retryable`, `permanent` (skip with reason) or `fatal` (stop and report).

## 8. Testing and validation

* **Unit:** each detector on constructed real positions; win-probability and Wilson interval maths; state machine transitions;
  fact-pack verifier rejecting an invented move or number.
* **Contract:** one `CoachStore` test run against `MemoryStore` and MySQL, as for `Store`.
* **Golden set:** Lichess puzzle themes, precision and recall per tag; detectors below the agreed bar stay disabled.
* **Statistics:** a synthetic player with a known failure rate (the interval covers it, small samples say INSUFFICIENT_DATA, a single
  disastrous game never makes a weakness).
* **Idempotency and recovery:** run a job twice, kill it halfway and resume, deliver a duplicate: counters identical.
* **Edge cases:** aborted and abandoned matches, resignation, timeout, bot games with no result, games as White and as Black,
  both players of one match, a game with a corrupt move list (skipped with a reason).
* **Regression:** the existing 1,100-line puzzle test suite passes unchanged; a test proves coach discovery does not touch
  `puzzle_*`.
* **Live-play impact:** a load test with the worker saturated, comparing move latency and play-queue rejections with it off.

## 9. Phases (each ships on its own, behind `CHESS_COACH_ENABLED`, off by default)

| Phase | Content | Value delivered |
|---|---|---|
| 0 | Measure search time from `chess-engine.log`; decide the open questions below; (if wanted) add the optional think-time field | Real cost numbers |
| 1 (**done**) | `crates/coach` skeleton, `CoachStore` + migration, job queue, `worker` sub-command, `Lane::Coach`, analyse finished games and keep evaluations, `GET /coach/status` | Persisted analysis; per-game accuracy and phase accuracy |
| 2 (**done**) | chess-core attack API, features, detectors, findings and tags with evidence, validation harness | Mistakes with motifs and links to positions |
| 3 (**done**) | Counters, weakness statistics and states, `GET /coach/weaknesses` | Recurring-weakness list, with the caveats in 14 |
| 4 (**done**, with deviations in 15) | Style statistics, dashboard APIs, a **Coach** tab in the web client (snapshots not built) | The dashboard |
| 5 (**done**, with deviations in 17) | Plans, puzzle tagging, progress measurement | Personal training plan |
| 5b (**done**, see 16) | Import of the player's own games (PGN): parser, limits, replay validation, quota, `IMPORTED` source kind | A history to coach from |
| 6 | `LlmProvider`, fact packs, citation verification, quotas, weekly report wording, **admin page** that enables the LLM per user | Natural-language coach |
| 7 (conditional; **not built**, see 17) | ML experiments if the gates in 3.9 are met; extraction if a condition in 3.1 is met | Only on evidence |

Existing components reused: the `Store` pattern and contract test; the conditional-claim idea of `claim_run`; `EngineLanes` and the
`Busy` handling; `chess-core` grading and replay; the puzzle service's severity rules as reference; `Caller`, `ApiError`, `ApiJson`;
the docs `ORDER` list; `logbook`; `ScriptedEngine`; the settings bit-layout discipline for permanent category codes; the `puzzles` table
as the exercise source.

## 10. Where I disagree with the brief

* **Do not label strategic "mistakes"** (plans, space, weak squares). Show measured features instead.
* **Do not estimate Elo** or a single "strength" number.
* **Do not add ML now**; revisit on the stated gates.
* **Do not reanalyse the whole history nightly.** Backfill a bounded recent window, then the rest slowly at low priority, if at all.
* **Do not pass every game to an LLM or call it from the nightly job.**
* **Do not claim causation** from "followed the plan, then improved".
* **Do not make the puzzle job read the new tables yet.** Once the analysis is stored, its pass one could use it and save
  most of its engine time, but that is a change to a working job and belongs after phase 3 with its own regression tests.

## 11. Decisions (answered 2026-12-13)

1. **History:** games played on this platform, **and players may import their own games** (new phase, below).
2. **Time management:** per-move think time is recorded from now on (optional `t` field in the stored moves).
3. **LLM:** off by default and enabled **per user from an admin-only page**. The repository has no roles, so the admin concept
   (proposed: a configured list of admin subjects, `CHESS_ADMINS`) is built with the LLM phase.
4. **Worker:** a second process of the same binary on the same machine.
5. **Which games are analysed:** not everything. A finished game is analysed only if it was finished within the last
   `CHESS_COACH_WINDOW_DAYS` (default **30**) when the worker first sees it, has at least 8 plies, and is not an analysis board.
   Older games, including old imported ones, are stored but **not** analysed.

Consequences of 5, stated plainly: the 60 and 90 day trends the brief asks for can only cover games that were analysed while they were
recent (so they fill in over time); a person who plays only a few games a month will stay at "not enough games yet" for a long time,
which is the honest answer; and an imported game is analysed only if it is recent enough.

**Changes to this document made by the decisions:** no `Lane::Coach` is needed (only the worker runs coach searches, so it owns a
private Stockfish process instead of a lane inside the server's `EngineLanes`); a new phase for import (PGN parser, size and
move-count limits, strict legality check by replaying every move, a per-person import quota, imported games marked `IMPORTED`
and never mixed into opponent-type statistics without that label); the admin page joins phase 6.



## 12. Phase 1 as built

What exists, and where it differs from the proposal above.

* **Crate `crates/coach`** (no I/O): `winprob` (win probability and per-move loss), `analysis` (one search per position, resumable,
  terminal positions not searched), `summary` (per side: graded moves, average win probability lost, accuracy, opening / middlegame /
  endgame, think-time figures), `job` (versioning, the dedupe key, retry delay, priority), `ports` (`EvalSource`, `CoachStore`),
  `worker` (discover, run one job, run until stopped). 26 unit tests.
* **Storage:** `migrations/0003_coach.sql` (`coach_job`, `coach_analysis`), `CoachStore` implemented for the in-memory and MySQL stores
  and held to one contract test (`tests/coach_store.rs`), the same way as the other stores.
* **Process:** `chess-server worker` (`startup::run_coach_worker`), `deploy/chess-coach.service`. It refuses to start without a
  database (a second process cannot see the web server's memory) or with `CHESS_COACH_ENABLED=false`.
* **Engine:** the worker builds its own `EngineLanes` and uses only the review lane (one thread), so no `Lane::Coach` was needed, as
  decision 5 already said. `coach_engine.rs` adapts `ChessEngine` to `EvalSource`.
* **API:** `GET /api/v1/coach/status`, `GET /api/v1/coach/games/{match|game}/{id}` (participants only; everyone else gets the same 404
  as for a game that does not exist). When the server keeps everything in memory the status says `enabled: false` and why.
* **Think time:** `t` in each stored move (milliseconds the mover took), written for matches and for the human side in games against
  the computer; absent in older games, and the summary counts only moves that have it. Pauses so long that the player had clearly left
  are counted apart (`awayMoves`) and kept out of the average.
* **Differences from the proposal:** `CHESS_COACH_ENABLED` defaults to **true** (the worker only runs when somebody starts it, so a
  default of off added a step without adding safety); the evaluation of a position is stored per game and version, not as a separate
  row per position, because nothing yet needs to look one position up across games.
* **Still to measure:** the real cost per game. The depth (12) and the 30-day window are settings, not conclusions; the number to
  find out is searches per game times seconds per search on the target machine, from `chess-engine.log`.
* **Not verified:** the worker has been run against a scripted engine and against MySQL only where `CHESS_TEST_DATABASE_URL` was set;
  it has not been left running against real Stockfish for a long time (see the end-to-end check in the README).


## 13. Phase 2 as built

* **Attack API in `chess-core`** (`board.rs`, `Position::board()`): attackers of a square, what a piece attacks, static exchange
  evaluation (`see`, with x-rays, ignoring pins as the usual definition does), what stands behind a piece on a line. Attack tables are
  `shakmaty`'s, wrapped so nothing outside chess-core sees `shakmaty`.
* **Motif rules** (`coach::motifs`): mate, back-rank mate, piece left to be taken (a capture winning material), fork, pin, skewer,
  discovered attack. Each is a few lines of geometry and material counting, written from the plain definition (nothing copied from
  `lichess-puzzler`), with a base score plus points for the facts that make it matter and a `basis` list saying which facts. Codes are
  permanent (1 to 7) because they are stored.
* **Classifier** (`coach::classify`, `CLASSIFIER_VERSION = 2`): a finding is a move of a *person* (never the computer) with at least 50 cp
  lost and at least 2 points of win probability lost. Tags come from the engine's best move in the position ("MISSED") and the engine's
  best reply to the played move ("ALLOWED"); tags under 50 are dropped; a finding with no tag stays untagged. A forced mate announced
  by the engine further away than one move is tagged from the engine's own words.
* **Features:** castling move, queen moves and development in the first ten moves, king in the centre at move 15, pawn islands at move
  15; only for games from the standard start position, and counted, not judged.
* **Storage:** `0004_coach_findings.sql`: `coach_classification` (which rules made a game's findings, the features), `coach_finding`,
  `coach_finding_tag`. Written in one transaction by replacing, so writing twice leaves one set. Memory and MySQL are held to one
  contract test.
* **Worker:** a game is classified right after it is analysed; `classify_pending` classifies games with no findings from the current
  rules (analysed before phase 2, or after a rule change) from the stored evaluations, with no engine.
* **API:** `GET /coach/games/{kind}/{id}/findings` (own moves only, with the position before each move), `GET /coach/categories`.

**What was deliberately left out, and why**

* **Overlooked threat by a null-move search**, as proposed in 3.6, needs extra engine searches per finding and so a second kind of job to
  checkpoint and retry. It is the right way to measure "did not see a threat" and is still to do; until then no tag claims it.
* **Failure to convert or to hold** needs the result of the game and belongs with the statistics of phase 3.
* **Deflection, decoy, removing the defender, double check, trapped piece, overloaded piece:** no rule of enough precision was written;
  a loss of those kinds is untagged rather than given a nearby label.
* **The bundled opening table** (the move where a game left theory): it would have to be written out by hand from memory, which is not
  a source. Nothing is claimed about openings.
* **The position cache for the opening** (3.5): an optimisation, not needed yet.
* **Validation against the Lichess puzzle database:** done once, see 13.1. The database is not kept in this repository.

**Known limits of what is there:** the PV is one move deep (the evaluation stores only the best move), so a motif is looked for in that
one move; a "missed" tag shows what the better move did, not that it was the reason the engine liked it; SEE ignores pins, so a capture
by a pinned piece can be over-credited; a fork is only counted when the targets are pieces (not pawns) and the forking piece cannot
be taken at a profit.

### 13.1 Measured against the Lichess puzzle database (2026-12-13)

The database (`lichess_db_puzzle.csv`, 6.2 million puzzles, 311 MB compressed; the site states it is CC0) was downloaded by the user and
decompressed outside the repository. The harness (`crates/coach/tests/golden.rs`, `lichess_puzzles`) ran the rules on the **first
300,000 puzzles**: for each, the opponent's move is played and the rule is run on the solver's first move, then compared with the
puzzle's theme tags. First rows are the rules as first written; second rows after the fixes below.

| Motif (Lichess theme) | Precision before | Precision after | Recall after | Hits scoring 80+: precision |
|---|---|---|---|---|
| mate (`mateIn1`) | 100% | 100% | 100% | 100% |
| back_rank (`backRankMate`) | 55% | 55% | 19% | 55% |
| hanging_piece (`hangingPiece`) | 16% | 16% | 78% | 32% (90+: 56%) |
| fork (`fork`) | 77% | **98%** | 64% | 99% |
| pin (`pin`) | 14% | 36% | 18% | 62% |
| skewer (`skewer`) | 19% | **70%** | 46% | 71% |
| discovered_attack (`discoveredAttack`) | 49% | 51% | 68% | 69% (90+: 76%) |

**How to read it.** A theme describes a puzzle's *whole solution* and is applied by Lichess's own tagger, which does not label
everything. So:
* **Recall is understated:** a fork two moves later, or a mate in two, is not in the first move. Do not read 18% as "finds one pin in
  five".
* **Precision is a lower bound:** every one of the dozen "false" back-rank mates read by hand was a genuine back-rank mate that
  Lichess had not tagged `backRankMate`; the 222 "false" mates were genuine checkmates. Captures and discovered attacks that win
  material but are not the puzzle's key idea are counted as wrong too.
* **Higher scores do agree more**: hanging 16% → 32% → 56%, pin 36% → 62%, discovered 51% → 69% → 76%. That is the one property a score
  is for.

**What reading the false positives changed (classifier version 1 → 2).** Four faults, each now a regression case in the golden set:
a move that checkmates is no longer also tagged fork, pin, skewer or discovered attack; a pawn in front of a more valuable piece is
no longer a "pin" (absolute pins to the king still are); a check is a skewer only when something worth taking, undefended or worth
more than the checking piece, is behind the king; a piece that can be swapped off at even material is not forking anything.
Fork precision rose from 77% to 98% and skewer from 19% to 70%. Nothing else was tuned: further changes would be fitting the rules to
Lichess's tagging choices and not to chess, and the harness would then stop being a test.

**Still weak.** `hanging_piece` is a capture that wins material by the exchange count, which is much broader than Lichess's
`hangingPiece`; in findings it is shown only with its score and basis, and the product should not present it as a puzzle-grade motif.
`pin` still includes real but unlabelled relative pins. Nothing here says the rules are *right*, only how they agree with one
reputable but incomplete labelling.

Found on the way: coach discovery had no upper bound, so a game dated after the moment being asked about counted as recent. In production
that cannot happen; in the shared test database it let far-future test data hide every free stretch of calendar. Discovery now also requires
`finished <= now` (memory and MySQL, with a contract case).

## 14. Phase 3 as built

**Counters** (`coach::counters`, `0005_coach_counters.sql`, `CLASSIFIER_VERSION = 3`). For each person in a game: per category, opponent
type and phase, `opportunities`, `failures` and `loss_sum` (win-probability points). Written with the findings in one transaction and
replaced with them. Games classified before this are classified again from their stored evaluations when the worker starts, without the
engine. `coach_classification` also records the opponent type.

| Category | Opportunity (never depends on what the person played) | Failure |
|---|---|---|
| `MISSED_<motif>` | the engine's best move has that motif (rule score at least 50) | the move was a finding |
| `ALLOWED_<motif>` | every move | the move was a finding and the engine's reply has the motif |
| `CONVERT_ADVANTAGE` / `HOLD_DEFENCE` | the engine had the person at least 3 pawns up / down | the move was a finding |
| `ACCURACY` | every move | the move was a finding |

"Finding" is one rule, shared with the classifier (`classify::finding_loss`: at least 50 cp and 2 points of winning chances), so the
counters and the findings cannot disagree. `ALLOWED_*` counts every move as a chance, so its rate is per move, not per chance, and it
is compared only with other people's `ALLOWED_*` rates. Opponent types: a person; the computer at Stockfish skill 0-6, 7-13, 14-20; the
computer at an unrecorded strength. Never mixed. Colour and time control, named in 3.7, are **not** contexts yet.

**Statistics** (`coach::stats`, `coach::weakness`): Wilson 95% interval; exact binomial tail (normal approximation beyond 400 chances);
Benjamini-Hochberg at 10%. A weakness needs 20 chances, 5 failures in 4 games, an interval wholly above the reference, **and** to
survive BH over every (category, opponent, stretch) tested at once, the stretches being the whole 90 days, the last 30 and the 60
before (a weakness that began last week would be diluted away in the 90-day figure). A phase-only weakness (`SITUATIONAL`) is tested
the same way over (category, opponent, phase), and needs the rest of the game *not* to be elevated. States: `EMERGING`, `PERSISTENT`,
`IMPROVING`, `SITUATIONAL`, `RESOLVED`, `NO_TREND` (elevated, but the recent or the earlier stretch is too thin to give a direction),
`NO_WEAKNESS`, `INSUFFICIENT_DATA`. `impact` is chances per game x failure rate x average loss, that is, win-probability points lost
per game to this category.

**Tested with synthetic players of known rates** (`weakness.rs`): the interval covers the true rate; four chances failed four times is
`INSUFFICIENT_DATA`; one game with thirty failures is not a weakness; forty players failing at exactly the reference rate across all
seventeen categories are flagged in under 2% of cases (the BH control working; the bound is loose on purpose); opponent types do not
leak into each other; peers replace the placeholder and the label says so; emerging, persistent, improving, resolved and situational
are each produced by the data the rules describe; the costliest outranks the commonest.

**Not measured, and said so in every answer where it applies**

* **The reference rate is a placeholder** until 10 other people each have 20 chances in a cell (`provisional_rate`: 15% of moves for
  accuracy, 20% for converting and defending, 40% of chances for finding a motif, 3% of moves for allowing one). They are *not*
  measurements; they were chosen high so that being too strict (telling someone something false about themselves) is less likely than
  being too lenient. Nobody should read a `provisional` weakness as "you are worse than other players".
* **Categories inherit the motif rules' precision.** `MISSED_HANGING_PIECE` rests on a rule that agreed with Lichess 16% of the time,
  pin 36%, discovered attack 51%, back rank 55% (13.1). Those categories carry a `caution`.
* **Peer rates carry their own uncertainty**, which is ignored (with 10 people and 200 chances it can matter).
* **No exponential weighting**, which 3.7 mentions: the windows are plain 30-day blocks.
* **`RESOLVED` cannot appear for 60 days**, and the 31-90 day windows stay empty at first: only games finished in the last 30 days are
  analysed (decision 5), so history builds up as the coach runs, or from a wider `CHESS_COACH_WINDOW_DAYS` and a backfill.
* **Examples are a subset of the failures:** a failure the rules could not tag is counted but cannot be shown.
* Games against the computer count as the person's, but never mix with games against people.

**Next:** phase 4 (style, dashboard, the Coach tab).

## 15. Phase 4 as built

**Style rows** (`coach::style`, `0006_coach_style.sql`, `CLASSIFIER_VERSION = 4`). One `coach_game_style` row per person and game, written
with the findings and counters in one transaction: colour, opponent type, result, own moves, accuracy figure, think time, best and worst
engine evaluation from the person's side, captures, the half move the last queen left, castling move, moves and failures when the
engine's best move was a capture or check ("sharp") and when it was not ("quiet"), first move and (as Black) the move answered. The result
is the recorded one, or for a game against the computer that ended on the board, read from the final position. Games already classified
are classified again from stored evaluations.

**Metrics** (`style::assess`, definitions in `style::definition`, served by `GET /coach/metrics`): points per colour, conversion
(reached +300, share won), resilience (reached -300, share not lost), sharp and quiet failure rates and their difference, queens-off share
and ply, captures per game, castling share and move, game length, accuracy, seconds per move, first moves. Shares: Wilson. Points: Wilson
on points over games, which treats a draw as half a game and is therefore approximate. Means: mean +- 1.96 standard errors. Difference:
Wald. **Nothing is shown from fewer than 10 games or moves; only `n`.** Opponent types are never mixed.

**API:** `GET /coach/overview`, `/coach/style`, `/coach/metrics`. `overview` lists *strengths* only when the reference is other people's
rate **and** the interval lies wholly below it; against the placeholder, nothing is called a strength.

**Client:** the Coach tab renders the overview; it shows the server's numbers and never computes one.

**Where this differs from 3.8 and section 5, and why**

* **No `coach_snapshot`.** Nothing reads it. Every figure is added up from per-game rows in one indexed query per person; a snapshot
  table would be a second copy that can go stale. Add one when a dashboard query is measured to be slow.
* **No half-life decay.** A plain 90-day window; a decayed estimate would need its own interval theory.
* **No opening repertoire by name.** No opening table is bundled (the Lichess openings dataset's licence is still unconfirmed), so
  "repertoire" is the person's own first moves, counted.
* **No single aggression score,** as 3.8 says. "Sharp compared with quiet" is the one measure that comes near it, and it is a
  difference of two mistake rates, not a temperament.
* **Colour is not a context of the weaknesses,** only of the score. Time control is not recorded per game here.
* **Examples have no link into a replay;** the client shows the game id, move and what was played, because the client has no way to open
  a finished game by id.

**Verified:** a pure test of every metric against hand-computed numbers; rows read from a real game (fool's mate, castling, captures);
the shared store contract on memory and MySQL; API tests for style, overview and metrics; the tab was drawn in a browser against a
server with the coach's JSON replaced by hand-made data (no real games existed), including examples, the table of every category, a
provisional reference and a withheld value. **Not verified:** the tab against the output of a worker that analysed real games; narrow
screens; the style metrics against any outside reference (there is none).

**Next:** phase 5 (plans); 5b (PGN import) is section 16.

## 16. Phase 5b as built: importing your own games

**What it does.** A person sends PGN text and says who they were (`asName`, matched against the White and Black tags ignoring case, or
`asColor` for a file in which they were always one side). `crates/coach/src/pgn.rs` reads it and replays every move with the rules
engine (`Position::uci_from_san`); the games are kept in `coach_import` (migration 0007), found by the same discovery as other games
(third arm of the eligibility query), and analysed by the same worker. The result is read through `/coach/games/imported/{id}` and
`/findings`. `POST|GET /coach/imports`, `DELETE /coach/imports/{id}`; the Coach tab has the form and the list.

**Distrust, in order.** The text is bounded (bytes, games, half moves, tags, tag length, variation depth) before anything is allocated
in proportion to it. Every move is replayed; a game with one bad move is refused whole and the reason names the move. Only standard
chess and a start position the rules engine calls legal. No text ever reaches Stockfish: only replayed UCI moves do, later, in the
worker. The person's name is matched, never trusted to pick someone else's games: a game is kept under the caller's own subject
and read only for them (another person gets 404, as with any game).

**Opponent type `IMPORTED` (code 6).** The opponent is unknown (a person? a computer? which level?), so imported games are their own
kind in the counters and the style rows and are **never mixed** with games against people or the computer. The statistics against
`IMPORTED` are therefore a person's rate over their own history of games from elsewhere, not a comparison with anyone.

**Where this differs from the design, and why**

* **90 days, not 30.** The design analysed games finished in the last 30. An import is how someone brings a history, and the statistics
  look back 90 days (with 30/60/90 windows), so an imported game is analysed if played within `CHESS_COACH_IMPORT_WINDOW_DAYS`
  (default 90). Platform games keep the 30-day rule. This is what makes the 60-day trend reachable.
* **Older games are refused at import, not stored and left unanalysed.** Keeping what will never be read would only use the quota.
* **No thinking times.** PGN clock comments (`[%clk]`) are not read. The style's time per move is therefore only from platform games.
* **The date is the file's word.** It can only make a game less weighty (outside the window it is refused), but a person can claim any
  date inside the window; nothing here can check it.
* **No dedupe against games played on this platform.** The opponent of an imported game is unknown, so there is nothing safe to match
  on; importing a platform game counts it twice (once as human, once as imported). Say so rather than guess at a match.
* **Quota is approximate.** The count and the insert are not one atomic step; two simultaneous imports by one person may overshoot
  `CHESS_COACH_IMPORT_MAX` slightly.
* **A deleted game stays deleted.** A worker that was analysing it when it was deleted finds the game gone and its result is dropped
  (a guard in `save_analysis` and `save_classification`), not written back.

**Verified:** the PGN reader (15 unit tests: move numbers, NAGs, comments, variations, castling spellings, ambiguity, illegal moves,
variants, dates, limits); the storage contract on memory and MySQL (save, duplicate, per-person duplicates, quota, listing, discovery
window, load, delete cascade, no resurrection after delete); the API (import, duplicate, worker analysis, counters of kind `IMPORTED`,
other people get 404 and cannot delete, refusals one by one with reasons, hostile input, quota, coach off or without a database); the
form drawn in a browser against hand-made JSON. **Not verified:** a worker with the real Stockfish on an imported game; PGN exports of
the large sites (only hand-written files); the form on narrow screens.

## 17. Phase 5 as built: the weekly plan

**What it does.** `GET /coach/plan` makes a plan the first time it is asked for in a week (weeks start Monday, UTC) from the weaknesses
`coach::weakness::assess` already measures. Tables `coach_plan` and `coach_plan_item` (migration 0008). The rules are in
`crates/coach/src/plan.rs` and are deterministic (ties are broken by category and opponent code):

* **Focus:** at most three weaknesses in the states `EMERGING`, `PERSISTENT`, `SITUATIONAL`, `NO_TREND`, by impact (percentage points
  of winning chances lost per game). Each keeps the rate over the last 90 days *as it was when the plan was made*.
* **Items:** per focus, from a fixed menu: **puzzles** (up to 3 of the person's own, see below), **review** (the 3 costliest moves,
  listed), **play** (2 games against the kind of opponent the weakness showed up against; not for imported games, which cannot be
  chosen). At most seven, taken round-robin (every focus's first item, then every one's second...), so a long list cuts the last
  focus's last items rather than a whole weakness.
* **Done:** puzzles solved since the plan was made and games played and analysed since are *counted by the server on every read*; a
  review is ticked by the person (nothing can see someone read their moves); any item can be skipped.
* **Change:** per focus, the rate in its category (opponent, and phase if situational) among games played since the plan began, beside
  the rate before, each with its Wilson interval and number of chances. `LOWER` or `HIGHER` only when the intervals do not overlap;
  under 10 chances since, `TOO_FEW`. The text always carries that this compares before and after and **does not show cause**.
* **The one adaptation (3.10):** `PERSISTENT` in this plan and the two before it -> the week starts with a longer review and fewer
  puzzles, and the plan says so and says it does not know which works better. `IMPROVING` and on last week's plan as something else ->
  kept one more week with puzzles only; improving for a second week, or not on last week's plan -> off the plan.

**Puzzle tagging without a tag table.** The design had `coach_puzzle_tag`. A puzzle (made by the daily job from the person's own game)
already names its game and move, and a finding names the same pair, so a puzzle belongs to a category when it sits on one of the
person's findings in it (puzzle `ply` counts from 0, finding `ply` from 1; matched on game and `ply + 1`). That is a join at read time:
no second copy to go stale and no change to the table the puzzle job owns. Cost: a lookup of up to 500 findings per category per
kind of opponent when a plan is made or read; measure before it matters.

**Where this differs from the design, and why**

* **No weekly report route.** The design's `GET /coach/reports/{week}` wording a week's story belongs with the language-model coach
  (phase 6). What can be said without one (the before/after per focus) is in the plan itself.
* **Opponent is not part of a puzzle's category.** A puzzle is a position; it does not have an opponent. A puzzle item counts any
  matching puzzle, whichever kind of game it came from.
* **A plan that has nothing to work on is not stored,** so someone who imports games on Wednesday gets a plan on Wednesday instead of an
  empty one until Monday.
* **"Two plans in a row" means the two plans before this one,** not two consecutive weeks: a person who skipped a week still has
  history. A weakness that went away and returned between them breaks the run, because the state must be `PERSISTENT` in both.
* **The baseline is the 90 days up to when the plan was made.** A game finished earlier but analysed later is in neither the before nor
  the since figure for that plan.
* **The before/after test is conservative.** Overlapping intervals can still hide a real difference; the text says that. There are no
  outcome labels to learn from, so nothing here learns which exercise helps.

**Phase 7 (machine learning) is not built, on purpose.** 3.9 set the gate: several thousand active players with at least 50 analysed
games each *and* a plan-follow-up outcome measured long enough to learn from. This platform has neither, and a model trained on a
handful of people would look confident and be wrong. Plans carry `generator` (`rules-1`) so a learned ranking could be told apart
later. Revisit when the gate is met.

**Verified:** 13 pure tests of the rules (selection, cut to a week, no puzzles, stalled weakness, improving weakness, ties, the
before/after verdicts, scope of the counts); the storage contract on memory and MySQL (one plan per week, plans read back whole,
history, marking once and again, only by the owner); the API (empty, a plan with puzzles that match and a stray one that does not,
progress from puzzles solved before and after the plan, games played, a clear improvement, review ticked and refused for counted
items, other people cannot touch an item, earlier weeks, a bad week, coach off); the box drawn in a browser against hand-made JSON;
**and the whole pipeline once with the real Stockfish**: two imported 24-ply games through the API, analysed by a separate worker
process on the scratch database, read back as findings (the two queen blunders, tagged), status and overview. **Not verified:** a plan
made from weeks of real play (none exists yet); the stalled rule on real data; how long the findings lookup takes with a large
history.
