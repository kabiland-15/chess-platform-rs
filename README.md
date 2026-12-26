# Chess platform (Rust)

The Rust port of the chess platform. It sits beside the Java version (`../chess-platform`), which stays untouched as the
reference. The HTTP API is the same `/api/v1` contract, so the web board (and anything else that talks to it) works
against either server.

**Done:** the rules, the Stockfish engine adapter, the HTTP API, the automatic review of every move, the log files, the
API reference page of its own, the web board served from one binary, sign-in through a token checker that the IAM
service plugs into (with a fake one for building and testing), two-player timed matches over WebSocket, **MySQL storage**
for games, matches and puzzles (a restart loses nothing), **daily puzzles** made once a day for each person from their own
mistakes, and a deployment kit for one machine (`deploy/`).
**Not started:** the real IAM token checker (needs the IAM contract). Until it exists the server cannot safely be put on the
internet: see "Deploying on one machine".

## Run it

Needs Rust (`brew install rust`), Stockfish (`brew install stockfish`) and MySQL 8. **Linux and Windows:
[docs/INSTALL.md](docs/INSTALL.md).** Everything is kept in MySQL, so the server does not start without a database (create
it first, see "Database"):

```bash
export STOCKFISH_PATH="$(command -v stockfish)"
export CHESS_DATABASE_URL='mysql://chess_app:PASSWORD@127.0.0.1:3306/chess'
./run.sh                        # builds, creates the tables, starts on http://127.0.0.1:8080
```

Then open <http://localhost:8080>. The API reference is at <http://localhost:8080/api-docs>. Stop it with Ctrl+C.

The release binary is one file (about 10 MB) with the web board and the API reference inside it:
`target/release/chess-server`. Copy it anywhere and run it.

### Settings

Everything is an environment variable with a default, so only `STOCKFISH_PATH` is needed to play. If Stockfish is not
found, the server still starts, `/api/v1/health` says why (with the exact command that fixes it), and every call that
needs the engine answers 503.

| Variable | Default | What it does |
|---|---|---|
| `STOCKFISH_PATH` | none | The Stockfish binary |
| `CHESS_BIND_ADDRESS` | `127.0.0.1` | Local only. Use `0.0.0.0` to reach it from another machine |
| `CHESS_PORT` | `8080` | |
| `CHESS_LOG_DIR` | `logs` | Where the four logs go (see "Logs") |
| `CHESS_LOG_CONSOLE` | `app,jobs` | Which logs also print on the console, from `access`, `app`, `jobs`, `engine`. The API timings are not on it by default |
| `CHESS_LOG_CONSOLE_LEVEL` | `info` | The least important level the console shows |
| `CHESS_CORS_ORIGINS` | `http://localhost:*,http://127.0.0.1:*,http://[::1]:*` | Origins that may call `/api` from a browser. `:*` means any port |
| `CHESS_DOCS` | `true` | Serve the API reference at `/api-docs`. Turn off on a public host |
| `CHESS_AUTH` | see below | `off`, `dev` or `iam`. How people sign in. Unset means `off`, but only while the server listens on this machine alone |
| `CHESS_IAM_ISSUER` | none | **Required with `CHESS_AUTH=iam`.** The IAM service's address exactly as it puts it in a token's `iss`, such as `https://login.example.com`. Must be `https`, except `http://localhost` and `http://127.0.0.1` while this server is private to the machine |
| `CHESS_IAM_AUDIENCE` | `chess` | The audience a token must be made for. A token for another application is refused |
| `CHESS_IAM_CLIENT_ID` | `chess-web` | The browser client the web board signs in as (a public client, Authorization Code + PKCE). Its redirect addresses are registered at the IAM service |
| `CHESS_IAM_SCOPE` | `openid profile chess` | What the web board asks for. `profile` is what puts the person's name in the token |
| `CHESS_IAM_INTROSPECT` | `off` | `off`: tokens are checked here, with no call per request. `always`: every token is also checked with the IAM service (a yes is remembered 30 seconds at most), which sees revoked tokens at once but needs credentials and answers 503 while the IAM service cannot be reached |
| `CHESS_IAM_API_CLIENT_ID`, `CHESS_IAM_API_CLIENT_SECRET` | none | This server's own confidential client at the IAM service (chess: `chess-api`). Needed for `CHESS_IAM_INTROSPECT=always`, and refused at start-up if only one is set. The secret is never logged, never in `/me`, never in any `Debug` output |
| `CHESS_SIGN_IN_URL` | none | Where the web board sends someone who is not signed in, if you want a link to a sign-in page of your own. Not needed with `CHESS_AUTH=iam`: the board has its own Sign in button |
| `CHESS_PLAY_MOVE_TIME_MS` | `500` | Thinking time for Stockfish's replies in PLAY |
| `CHESS_SANDBOX_DEPTH` | `14` | Search depth for "engine move" in SANDBOX |
| `CHESS_SEARCH_TIMEOUT_SECONDS` | `60` | A deeper search is stopped and its partial result used |
| `CHESS_DEFAULT_SKILL_LEVEL` | `10` | |
| `CHESS_PLAY_HASH_MB`, `CHESS_PLAY_QUEUE_WAIT_SECONDS` | `32`, `10` | The play engine (see below) |
| `CHESS_ANALYSIS_THREADS`, `CHESS_ANALYSIS_HASH_MB`, `CHESS_ANALYSIS_QUEUE_WAIT_SECONDS` | `2`, `128`, `30` | The analysis engine. Threads are capped at the CPU count |
| `CHESS_REVIEW_HASH_MB`, `CHESS_REVIEW_QUEUE_WAIT_SECONDS` | `64`, `60` | The review engine |
| `CHESS_REVIEW_ENABLED`, `CHESS_REVIEW_DEPTH` | `true`, `10` | The automatic review of every move |
| `CHESS_MATCH_MIN_INITIAL_SECONDS`, `CHESS_MATCH_MAX_INITIAL_SECONDS`, `CHESS_MATCH_MAX_INCREMENT_SECONDS` | `15`, `10800`, `180` | What time controls a match may have |
| `CHESS_MATCH_FIRST_MOVE_SECONDS` | `60` | A player who has not made the first move in this time ends the match unplayed |
| `CHESS_MATCH_WAITING_SECONDS` | `1800` | An invitation nobody opens is cancelled after this long |
| `CHESS_MATCH_ABANDON_GRACE_SECONDS` | `60` | How long a player may be gone before the opponent can claim the win |
| `CHESS_MATCH_HEARTBEAT_SECONDS` | `15` | The server pings each WebSocket this often, and closes one that has been silent for three times as long |
| `CHESS_WS_TICKET_SECONDS` | `30` | How long the one-use ticket for opening a WebSocket stays valid |
| `CHESS_DATABASE_URL` | none, **required** | `mysql://user:password@host:3306/database` |
| `CHESS_ID_BLOCK_SIZE` | `1000000` | How many primary-key numbers an account is given at a time |
| `CHESS_ID_AUTO_EXTEND` | `true` | Give another block by itself when one is used up (see "Primary keys") |
| `CHESS_DB_MAX_CONNECTIONS`, `CHESS_DB_ACQUIRE_TIMEOUT_SECONDS` | `10`, `5` | Connections this instance keeps open (MySQL's own limit is shared with everything else on it), and how long a request waits for one |
| `CHESS_DB_MIGRATE` | `true` | Create or update the tables at start. Say `false` where the server's database user may not change the schema, and run `chess-server migrate` instead |
| `CHESS_INSTANCE_ID` | `main` | 1 to 12 lower-case letters and digits. Names this server, and starts every match id it makes (see "Scaling") |
| `CHESS_PUBLIC_FACING` | `false` | `true` behind a reverse proxy. The server then refuses to run without a real sign-in setting, refuses the fake one, and with `CHESS_AUTH=iam` demands an `https` issuer |
| `CHESS_PUZZLES_ENABLED` | `true` | The daily puzzle job |
| `CHESS_PUZZLE_START_HOUR_UTC` | `3` | The job does not start for the day before this hour (UTC) |
| `CHESS_PUZZLE_TICK_SECONDS` | `300` | How often it looks for people who are due. A person is done once a day however often it looks |
| `CHESS_PUZZLES_PER_DAY`, `CHESS_PUZZLE_GAMES_PER_RUN` | `5`, `5` | The most puzzles, and the most games looked at, per person per day |
| `CHESS_PUZZLE_DEPTH`, `CHESS_PUZZLE_ACCEPT_WITHIN_CP` | `12`, `30` | How deep the engine searches (the quick scan uses 2 less), and how close to the best a move must be to also solve a puzzle |
| `CHESS_COACH_ENABLED` | `true` | The coach (see *The coach*). Off: `chess-server worker` refuses to start and the API reports it as off |
| `CHESS_COACH_DEPTH` | `12` | How deep the worker searches each position of a game (1 to 30) |
| `CHESS_COACH_WINDOW_DAYS`, `CHESS_COACH_MIN_PLIES` | `30`, `8` | Only games that ended within this many days are analysed, and games shorter than this many half moves are skipped |
| `CHESS_COACH_IMPORT_WINDOW_DAYS`, `CHESS_COACH_IMPORT_MAX` | `90`, `200` | An imported game is analysed only if it was played within this many days (older ones are refused at import), and how many imported games one person may keep |
| `CHESS_COACH_BATCH`, `CHESS_COACH_MAX_BACKLOG` | `50`, `500` | Games queued per look, and the queue length at which it stops looking (so a long outage does not pile up work) |
| `CHESS_COACH_LEASE_SECONDS` | `300` | How long a worker owns a game without a sign of life before another may take it |
| `CHESS_COACH_DISCOVER_SECONDS`, `CHESS_COACH_IDLE_SECONDS` | `60`, `5` | How often the worker looks for newly finished games, and how long it sleeps when there is nothing to do |
| `CHESS_SLOW_REQUEST_MS` | `3000` | An `/api` call this slow is logged as SLOW |
| `RUST_LOG` | `info` | What the log files keep. `info,branch=debug` also writes the result of every logged `if` check; `info,engine=debug` every review search |

A value that is set but not understood stops the server at startup with a message naming it.

## What is here

| Crate | What it does | Java counterpart |
|---|---|---|
| `crates/chess-core` | Rules: FEN, UCI, SAN, legality of a position (a sandbox board may be illegal, with every reason spelled out), results, move grading. Moves and SAN come from [`shakmaty`](https://crates.io/crates/shakmaty). | `chess-core` |
| `crates/engine` | The only code that starts Stockfish. UCI over stdin/stdout, one queue per process, three lanes, queue-wait cap, restart-once, health check, cancel on disconnect. | `stockfish-adapter` |
| `../logbook` | The logging framework, in its own repository: four logs, request ids, `branch!` and `Timer`, an axum access log. | |
| `crates/coach` | The coach's logic with no I/O: how a game is evaluated and summarised, win probability, the job rules (retries, dead letters). Talks to an engine and a database only through two traits. | |
| `crates/server` | The HTTP API (`axum`), matches, puzzles, the storage layer (MySQL), the review, the log files, the API reference, the embedded web board. | `chess-api` + `web-client` |
| `deploy/` | What to put on the machine: MySQL set-up, an environment file, a systemd unit, nginx, a backup script. See "Deploying on one machine". | |
| `web-client/` | The board: three static files, no chess rules in them. Four sections: **Home** (play the computer: six opponents that are Stockfish held back to different strengths, plus an analysis board), **Friends** (invite link, optional clock), **Puzzles**, and **Settings** (rooms, boards, piece designs and how the board behaves; kept in the browser and, when signed in, saved to the account: see *Player settings*). A match goes on in the background while you are in another section. Five hand-drawn SVG piece designs (modern, classic, gilded, diagram, neon), seven rooms, ten boards, sliding moves, a score bar that slides instead of blanking, `prefers-reduced-motion` respected. Diverged from the Java project's copy. | `web-client` |
| `parity/` | The checks that compare this against the Java version (see below). | |

## The API

Every route is under `/api/v1`. JSON in, JSON out. Every endpoint that returns a game returns the same `GameView`.

| Method and path | What it does |
|---|---|
| `POST /games` | Create. `{mode: PLAY\|SANDBOX, humanColor, skillLevel 0-20, fen?}` |
| `GET /games/{id}` | Read |
| `POST /games/{id}/moves` | `{uci, skillLevel?}`. In PLAY, Stockfish's reply is played in the same call |
| `POST /games/{id}/setup` | SANDBOX. `{pieces:[{square,color,type}], sideToMove, castling, enPassant}`. Clears the move list |
| `POST /games/{id}/engine-move` | SANDBOX only. Skill 20, fixed depth |
| `POST /games/{id}/analysis` | `{depth (default 18, max 25), multipv (default 1, max 3)}`, body optional. Never changes the position |
| `POST /games/{id}/resign` | PLAY only |
| `POST /games/{id}/undo` | In PLAY takes back both moves, in SANDBOX one |
| `POST /matches` | Two-player match. `{timeControl?: {initialSeconds, incrementSeconds}, color: WHITE\|BLACK\|RANDOM}` (see below) |
| `POST /matches/{id}/join` | Take the free seat. Safe to repeat |
| `GET /matches/{id}` | The match, from your side. Players only, anyone else gets 404 |
| `POST /matches/{id}/ticket` | A one-use ticket for the WebSocket |
| `GET /matches/{id}/live` | The WebSocket (`?ticket=` or a bearer token) |
| `POST /matches/{id}/review` | A finished match as an analysis board of your own |
| `GET /puzzles/status` | How many puzzles are waiting, and when the next ones come |
| `GET /puzzles/next` | Your next puzzle (204 if none). Never carries its answer |
| `POST /puzzles/{id}/attempt` | `{uci}`. Solves it, or counts a try. The answer comes back only when solved |
| `POST /puzzles/{id}/give-up` | Closes it and shows the answer |
| `GET /puzzles?status=&limit=` | Your history |
| `GET /coach/status` | How many of your games the coach has analysed, skipped, and still has to do |
| `GET /coach/games/{match\|game\|imported}/{id}` | What the coach found in one of your finished games: per side, the graded moves, accuracy, phases and thinking time; and the engine's evaluation of every position |
| `GET /coach/games/{match\|game\|imported}/{id}/findings` | Your own moves in a finished game that gave something away, each with the position before it, what the engine preferred, and **tags** (a fork or mate you missed, a piece you left to be taken...) with their evidence |
| `GET /coach/lessons` | Your newest analysed games, with how many mistakes you made in each and the move that turned it from winning or level into losing |
| `GET /coach/games/{match\|game\|imported}/{id}/lesson` | The same moves as the findings, ready for a board: the position before and after, the legal moves so a better one can be tried, and the reasons |
| `POST /coach/imports` | Import your own games from PGN text (`pgn`, and `asName` or `asColor`). Every move is replayed; each game is `imported`, `duplicate` or `refused` with the reason |
| `GET /coach/plan` | This week's training plan: up to three weaknesses, each with the rate **before** the plan and **since** (intervals, number of chances, and a verdict that never claims a cause), and up to seven items (your own puzzles, a review of your costliest moves, games to play) with how far each is. `?week=YYYY-MM-DD` reads an earlier week |
| `POST /coach/plan/items/{id}/done`, `/skip` | Tick a review (the only item nothing can see you do), or skip any item |
| `GET /coach/imports` | The games you imported and how far the coach has got with each |
| `DELETE /coach/imports/{id}` | Deletes an imported game and everything the coach made from it |
| `GET /coach/categories` | What every tag means, the rule it is decided by, and what its score is; every weakness category and state |
| `GET /coach/overview` | The dashboard in one call: games looked at, move accuracy by kind of opponent with intervals and last-30-days against the 60 before, the costliest weaknesses, what is improving, strengths (only against other people's rates), and the style |
| `GET /coach/style` | How you play: points per colour, converting and saving positions, mistakes in sharp against quiet positions, when queens come off, castling, game length, time per move, your first moves. Each with `n`, an interval and its definition; nothing shown from fewer than 10 games |
| `GET /coach/metrics` | The definition of every number above |
| `GET /coach/weaknesses` | What you keep getting wrong: per category and kind of opponent, chances, failures, rate with its 95% interval, the reference it is compared with, 30/60/90-day figures, a state (`PERSISTENT`, `EMERGING`...) and the cost per game. `INSUFFICIENT_DATA` when there are too few games. |
| `GET /coach/weaknesses/{category}` | One category in full, with your costliest moves in it as examples (game, ply, what you played, what the engine preferred) |
| `GET /health` | Did Stockfish answer `isready`, and does the database answer? Open to everyone |
| `GET /settings/options` | Every player setting on offer, what each can be, its default. Open to everyone |
| `GET /settings`, `PUT /settings` | The signed-in person's saved settings, and a partial save of them (see *Player settings*) |
| `GET /me` | Who is signed in, and how people sign in here. Open to everyone, so the board can ask before it has a token |

Errors always have one body: `{status, message, reasons}`, plus `legalMoves` on a rejected move. 400 bad move, bad square,
bad request. 404 unknown game. 409 wrong mode or game over. 422 illegal position, with every reason listed. 503 Stockfish
unavailable, or busy (then with `Retry-After`). For matches, 404 also covers a match you are not in, and 409 a match that is
full, over, or not yet finished when you ask to analyse it.

Every endpoint, who may call it, its parameters and the status codes it answers with are on the reference page at `/api-docs`. The page deliberately does not publish the shapes of the request and response bodies, and there is no OpenAPI document or Swagger UI.

### Three Stockfish processes

| Lane | Used for |
|---|---|
| `play` | Stockfish's replies in PLAY, "engine move" in SANDBOX |
| `analysis` | analysing a position, grading a move |
| `review` | the automatic analysis of every move (depth 10, one line) |

A move never waits behind an analysis. If a search cannot start within its lane's queue wait, it is rejected with 503 and
`Retry-After`, and in PLAY the human move is not kept. **A client that hangs up cancels its search**: a queued one is
skipped, and a running one is sent `stop`, so the engine is free at once. (The Java version kept running the search of a
closed browser tab.)

### Automatic analysis of every move

After every change to a game the server searches, in the background, every position it has not searched yet. `GET
/games/{id}` carries the results: `review` (`running`, `error`, `depth`, `analysed`, `total`, `positions[]`), and on each
history entry `classification`, `centipawnLoss`, `bestMoveSan` and `fen`. While `review.running` is true, ask again. A
grade from the deeper manual `/analysis` is kept in preference to the review's.

## Two-player matches

Two signed-in people play each other, timed or untimed. Matches need sign-in: with `CHESS_AUTH` off there is nobody to
seat, and making a match answers `409`.

**How it works.** Plain HTTP for the set-up, a WebSocket for the play.

1. `POST /api/v1/matches` with `{"timeControl":{"initialSeconds":300,"incrementSeconds":3},"color":"WHITE"}` (leave out
   `timeControl` for an untimed match; `color` is `WHITE`, `BLACK` or `RANDOM`). You are seated and the match waits.
2. Send your friend the link `http://host/#match=<id>`. Opening it takes the other seat (`POST /matches/{id}/join`).
3. `POST /matches/{id}/ticket` returns a one-use ticket (30 seconds). Open `ws://host/api/v1/matches/{id}/live?ticket=…`.
   A browser cannot put a token in a WebSocket's headers, which is why the ticket exists. A client that can set headers
   may send the bearer token on the upgrade request instead.
4. The server sends `{"type":"state","match":{…}}` when you connect and after every change: the whole match, from your
   side of the board. It looks like a game (`fen`, `legalMoves`, `history` with the position after each move, `result`),
   plus the players, `clocks`, `drawOffer`, `opponentConnected` and `canClaimAbandon`. A refused request comes back as
   `{"type":"error","code":"NOT_YOUR_TURN","message":"…"}` (an illegal move also carries `legalMoves`).
5. You send `{"type":"move","uci":"e2e4","ply":0}` (`ply` is how many half moves you believe have been played, so a stale
   or repeated move is refused rather than played twice), `resign`, `offerDraw`, `acceptDraw`, `declineDraw`, `abort` and
   `claimAbandon`.
6. When it is over, `POST /matches/{id}/review` gives each player a board of their own (a SANDBOX game) holding the moves,
   with the automatic review running. The engine is never available during a match: that would be cheating.

**Rules of the clock.** All time is the server's. Nobody's clock runs until both players have moved once, so each side's
first move is free (a player who never makes it ends the match after `CHESS_MATCH_FIRST_MOVE_SECONDS`). After that the
side to move is on the clock. A move costs the time it took and earns the increment. A clock that reaches zero loses,
unless the opponent could never have mated (a lone king, or a king and one minor piece), which is a draw. The server
ends the match at that moment by itself, and a move that arrives after it is refused. The browser's clock only counts the
server's last figure down between messages.

**Leaving.** A player whose last connection closes is "gone". Clocks keep running. After the grace period the opponent
may claim the win (`claimAbandon`, result `ABANDONMENT`). Coming back, with a new ticket, cancels the claim and the
server sends the whole state again, so a reload, a dropped network or a second tab all work. A connection that says
nothing for three heartbeats is closed, which is how a silently dead network is noticed.

**Draws.** An offer can be made once both players have moved. A move, or the other player's decline, withdraws it. If
both players offer, that is an agreement. Either player may abort until both have moved.

A live match is run in memory (its clocks and connections) and written to the database after every change.

## Database

Everything is kept in MySQL 8. Games, review results, review progress and WebSocket tickets are read from the database on
each request; nothing about them is held in a server's memory. Only live matches run in memory (clocks and connections),
and they are rebuilt from the database after a restart.

### Primary keys

Every primary key is a `BIGINT`, and no two rows of any two tables share a value, so a table that joins two others can
refer to either by number. `users` holds each account's block (`range_start`, `range_end`, `last_used`), `user_id_ranges`
every block it has ever had, `id_allocator` where the next block starts. The key column is `pk` (`id` in `users`,
`user_id_ranges`, `id_allocator`, `coach_job`, `coach_finding`). The text ids the API shows are unchanged, as unique keys.
The sign-in service has its own database and its own keys. See [docs/INSTALL.md](docs/INSTALL.md) for the `ids` commands.

* **Games** are stored as the start position and the list of moves. Loading replays the moves with the rules from
  `chess-core`, and refuses a game that does not replay to the position it says it is in. Every write is the whole game
  with a version number, and a write from a stale copy is refused (this is what lets more than one server share the
  database). The automatic review's results are stored per position in `game_evals`.
* **Live matches** are written in the background after every change. After a restart each one is rebuilt: the board, the
  clocks (**the time the server was down is not charged to anybody**), and an open draw offer. Nobody is connected yet, so
  each player counts as gone from that moment, with the usual 60 seconds before the other can claim the win. An invitation
  nobody had accepted still works.
* **If MySQL goes away:** anything that reads or changes a game is refused with a 503 and `Retry-After`; `/health` says
  `DEGRADED`. Live matches keep running, and their writes are retried every two seconds.
* **Names are compared exactly.** The tables use `utf8mb4_0900_as_cs`, so the IAM service's ids `Alice` and `alice` are two
  people.
* **The schema** is pictured in [docs/schema.md](docs/schema.md).
* **Tables** are created by `crates/server/migrations/0001_init.sql`, applied at start (`CHESS_DB_MIGRATE=true`) or by
  `chess-server migrate`. Migrations only go forward: take a backup first (`deploy/backup.sh`).
* The URL holds a password, so it is never printed: not in the log, not in the settings dump, not in an error.

### Player settings

What a player chose (the look and how the board behaves) is saved per person, in four entities: **BOARD** (squares, room),
**PIECES** (design, size, tilt, shadow), **ON_BOARD** (coordinates, move dots, last-move highlight, score bar, check glow,
confirm resign, auto-queen) and **MOVEMENT** (piece speed, the computer's own pace, click-to-move, drag-to-move).

* Each entity is **one `u32`**, and every setting owns some of its bits (a flag one bit, a choice as many as it needs; a
  board is 5 bits so there is room for 32). The table `user_settings(subject, entity, bits, updated_at)` holds one row
  per person and entity. A bit position or a number given to a choice is never changed or reused: a test pins the layout.
* The stored value is the bits **XOR the entity's defaults**. A person who changed nothing is all zeros, and a setting
  added later reads as its default in every old row, so adding one needs no data migration. Changing a default does not
  change what anybody already saved.
* The API speaks names, not numbers: `GET /settings/options` lists everything on offer (the page builds its choices from
  it), `GET /settings` and `PUT /settings` read and save. A save is a partial patch, validated as a whole (a bad name or
  value refuses the whole request, one reason per problem), and written in one transaction. At least one of click-to-move
  and drag-to-move must stay on. With sign-in off (`409`) the page keeps settings in the browser only.
* To add a board or a piece design: one line in `crates/server/src/settings.rs`, the colours in `style.css` or the
  drawings in `index.html`. A test fails if the server offers something the page cannot draw.

Set up the database and two users (one owns the tables, one is what the server runs as and can only read and write rows):
`deploy/mysql-setup.sql`. That split is tested: the server runs fully as the data-only user, and `DROP TABLE` is refused.

## Daily puzzles

Once a day, for each person, the server goes through the games they have played since the last time (up to 5, from the last
30 days: matches against friends, and games against Stockfish that have been quiet for half an hour) and turns their own
mistakes into puzzles. A puzzle is the position **before** a move they played badly, with them to move: *you played this here,
find a better move.* The engine's move solves it, and so does any move within 30 centipawns of it.

* **What counts:** a move that gave away 50 centipawns or more, graded exactly as the board grades it (Inaccuracy 50 to 99,
  Mistake 100 to 199, Blunder 200 and over), or a **missed forced mate**.
* **What is left out, because nothing is learned from it:** the first three moves of each side; a position that was already
  lost, or one that was still easily won after the move; a position where another good-looking move sits just behind the
  answer (so a puzzle never rejects a reasonable move); a forced move; a move the engine itself would play.
* **Two passes:** a quick scan of every one of their moves (depth 10), then a deeper search (depth 12) of the worst suspects.
  A move that only looked bad when searched shallowly does not become a puzzle.
* **At most 5 a day**, the worst first (missed mates, then blunders, mistakes, inaccuracies), and no more than 3 from one game.
* **Once a day, enforced by the database.** A run starts by claiming the day for that person with one conditional `UPDATE`
  that only one caller can win. Two ticks, two server instances, or a restart in the middle cannot make anyone's puzzles
  twice (tested with eight simultaneous claims). Each game is looked at once per person. If the engine is unavailable the
  day is handed back and the next tick tries again; a run that died is taken over after two hours.
* **It never competes with players:** it uses the review engine, the one nobody waits on, and starts for the day only after
  `CHESS_PUZZLE_START_HOUR_UTC` (default 03:00 UTC).
* **The answer stays on the server** until the puzzle is solved or given up. The puzzle the board receives has the position
  and the legal moves and nothing that points at the answer; after two wrong tries the square of the piece to move is given.

In the web board, the **Daily puzzles** box shows how many are waiting and when the next ones come. Puzzles are private to the
person whose games they come from, and need sign-in.

## The coach

The coach looks at games people have **finished** and keeps what the engine thinks of every position, so that later
features (the kinds of mistake you repeat, a training plan) have something solid to stand on. So far it analyses games and says
what each costly move was in chess terms (see *Findings and tags* below), counts what you repeat (see *Recurring weaknesses* below), describes how you play, imports your own games, and makes a weekly training plan. It does not talk: the language-model coach is not built.

* **A second process.** `chess-server worker` is the same program started a second time. It reads the same settings and the
  same database, listens on no port, and needs `CHESS_DATABASE_URL` (a separate process cannot see the web server's memory).
  It uses its own Stockfish, on the quiet one-thread lane, so it does not take cores from games being played. See
  `deploy/chess-coach.service`.
* **Which games.** Only games that ended within the last `CHESS_COACH_WINDOW_DAYS` (30), at least 8 half moves long, not
  sandbox boards. Older games are never analysed. Games against the computer count as finished after half an hour of quiet.
  The newest are done first (under an hour old, then under a week, then the rest).
* **One search per position.** A game of N moves costs N+1 searches at `CHESS_COACH_DEPTH`; a checkmate or stalemate is
  not searched. From the evaluations come, per side: moves graded with the board's own limits (50, 100 and 200
  centipawns), the average win probability given away per move, an accuracy figure (not comparable with other sites'),
  opening / middlegame / endgame figures, and how long moves took when that was measured.
* **Think time.** Every move now records how long the mover thought (`t` in the stored moves). Older games have none, and
  the figures say how many moves they are based on.
* **Safe to run twice, kill, or restart.** Work is a queue in the database: each game is queued once (a unique key), a
  worker holds a game on a lease and saves its progress every few positions, a worker that dies is taken over after
  `CHESS_COACH_LEASE_SECONDS` and carries on where it stopped, results are written so that writing twice leaves one row, and
  two workers never take the same game (`FOR UPDATE SKIP LOCKED`).
* **Failure.** A game that fails is retried after 30 s, 1 min, 2 min, 4 min (a little jitter added so games that failed together do not
  return together), and after 5 failed attempts is given up on and kept as a dead letter with its last error. An engine that is down is not the game's fault: those attempts do not count, and the worker waits (30 s doubling to 5
  min). An unreadable game is recorded as skipped with the reason, never retried.
* **Backpressure.** No new games are queued while `CHESS_COACH_MAX_BACKLOG` are waiting.

```bash
chess-server worker          # with the same environment as the server
```

**Findings and tags (phase 2).** From the stored evaluations the coach picks out each move of a person's that gave away at least
50 centipawns *and* at least 2 points of winning chances (so losing a little when already far ahead is not one), and says what the
move was, in chess terms, using fixed rules written out in `crates/coach/src/motifs.rs`:

| Tag | Rule, in short |
|---|---|
| `mate`, `back_rank` | A move that checkmates (a back-rank mate when the king is boxed in by its own pieces and checked along the rank), or a forced mate the engine announced |
| `hanging_piece` | A capture that wins material by the exchange count |
| `fork` | One piece attacks two pieces (the king, or pieces worth more than it or undefended) and cannot itself be taken at a profit |
| `pin`, `skewer` | A bishop, rook or queen on a line with two enemy pieces: the front one is worth less than the back one (or the king) for a pin, more for a skewer |
| `discovered_attack` | A piece moves and uncovers an attack by a bishop, rook or queen behind it |

Each tag has a **role**: `MISSED` (the move the engine preferred had it and the player did not play it) or `ALLOWED` (the engine's reply
to the player's move had it). The tag's `score` (0 to 100) is the strength of evidence under the rules, **not a probability**, and its
`basis` lists the facts behind it. A move whose loss shows no motif stays **untagged**: the coach does not invent a reason.
What it cannot see: a tag describes the one move that followed (a fork two moves away is not found), nothing here says why a person
played a move, and "poor planning" or "weak squares" are not detected at all. Opening features (when each side castled, queen moves
and development in the first ten moves, king in the centre at move 15, pawn islands at move 15) are counted, not judged.

The rules carry a version. After they change, the worker classifies every analysed game again **from its stored evaluations**, with no
engine, and a game analysed before the classifier existed is picked up the same way.

**How well the rules agree with outside labels** was measured once on the first 300,000 puzzles of the Lichess puzzle database (CC0;
not kept here): precision against its theme tags is 100% for mate, 98% for fork, 70% for skewer, 36% for pin, 51% for discovered
attack, 55% for back-rank mate and 16% for "piece left to be taken" (higher scores agree more: 56% at 90+). Lichess does not
label everything and a theme describes a whole solution, so precision is a lower bound and recall (64% for forks, 18% for pins) is
understated. Reading the false positives found four faults, now fixed; the full table and its caveats are in
`docs/coaching-architecture.md` 13.1. `crates/coach/tests/golden.rs` also pins the rules to hand-made positions, and its
`lichess_puzzles` test repeats the measurement (`COACH_PUZZLE_CSV=/path/lichess_db_puzzle.csv cargo test --release -p coach --test golden lichess_puzzles -- --ignored --nocapture`;
`COACH_SHOW=pin` prints disagreements to read).

**Recurring weaknesses (phase 3).** For every game the worker also counts, per person, how often a chance came up and how often it
was missed, by category (finding each motif, not allowing each motif, converting a winning position, defending a worse one, accuracy
in general), by kind of opponent (a person, or the computer at three strengths: never mixed) and by phase. The counters are stored per
game and replaced with the findings, so a retry cannot count twice. `GET /coach/weaknesses` adds them up over 90 days and says,
honestly: nothing under 20 chances; a weakness needs 5 failures in at least 4 different games (one terrible game is not a pattern), a
Wilson 95% interval wholly above the reference rate, and has to survive Benjamini-Hochberg control of the false discovery rate over
everything tested. States compare the last 30 days with the 60 before. **What is not measured:** until 10 other people have enough
games the reference is a fixed placeholder (`reference.provisional` is true; the numbers are in `coach::weakness::provisional_rate`);
a category built on a motif rule that agreed poorly with Lichess (hanging piece, pin, discovered attack, back rank) carries a
`caution`; and nothing shows a weakness *resolving* until the coach has watched a person for 60 days. See
`docs/coaching-architecture.md` 14.

**The Lessons tab.** Pick an analysed game and go through your moves that gave something away, on the board. It opens on the
move that turned the game (from better than a 30% chance to 30% or worse, by the engine's evaluation), lets you try the better move,
and shows your move, the engine's, and the reasons the coach recorded. No language model is involved.

**The Coach tab (phase 4).** A page of its own (after Puzzles) that draws `GET /coach/overview`: accuracy by opponent, what costs you
most (each with its mistakes, chances, interval, the dashed reference line and a *Show my moves* button for examples), what is
getting better, strengths, and how you play. It computes nothing: a number the server withheld shows as "not enough yet". Style
statistics are stored per person and game (`coach_game_style`) and added up on request: points per colour (an approximate interval,
a draw counting half), converting a +300 position and saving a -300 one, mistakes in sharp (best move a capture or check) against
quiet positions as a difference with its interval, when the queens come off, captures, castling, length, accuracy figure, time per move,
and first moves. There is no "aggression score" and no opening names (no opening table is bundled): openings are your own first
moves, counted. **Not built from the design:** weekly snapshots (`coach_snapshot`: nothing reads them; the figures are cheap to add
up), and the 30-game decay window (plain 90 days instead). See `docs/coaching-architecture.md` 15.

**Importing your own games (phase 5b).** The Coach tab ends with a box to paste a PGN or choose a file and say who you were (a name,
or White or Black). `crates/coach/src/pgn.rs` reads it with fixed limits (about 1 MB, 50 games a call, 500 half moves, variations
skipped, comments dropped) and replays **every move** with the rules engine: a game with one illegal or unreadable move is refused whole,
with the move named. Also refused: variants, no result, no date or one in the future or older than `CHESS_COACH_IMPORT_WINDOW_DAYS`,
fewer than 8 half moves, and a name on neither side. The same game is kept once per person. The worker then analyses it like any
other. **What an imported game cannot give:** the opponent is unknown, so its counters carry their own opponent kind (`IMPORTED`,
"imported games (opponents unknown)") and are never added to those against people or the computer; there are no thinking times; and
the date is the file's own word. Deleting a game removes its analysis, findings, counters and style row. See
`docs/coaching-architecture.md` 16.

**The weekly plan (phase 5).** `GET /coach/plan` makes the week's plan the first time it is asked for (weeks start on Monday, UTC)
and not while nothing stands out, so one can appear later in the week. `crates/coach/src/plan.rs` picks at most three weaknesses by what
they cost (the ones that are `EMERGING`, `PERSISTENT`, `SITUATIONAL` or `NO_TREND`; an `IMPROVING` one stays one more week with
less to do and then comes off) and gives each, from a fixed menu: your own puzzles on that pattern (a puzzle belongs to a category when
it sits on one of your findings in it), a review of your own costliest moves in it, and a couple of games against the kind of
opponent it showed up against. Seven items at most. Puzzles solved and games played are counted from what happened since the plan was
made; a review is ticked by you. Each weakness shows its rate before the plan and since, and calls a difference only when the
intervals do not overlap; it never says the plan caused it. The only thing the plan learns: a weakness that is still `PERSISTENT` after
two plans starts its week with a review instead of more puzzles, and says so. Imported games get no "play" item. See
`docs/coaching-architecture.md` 17.

Not yet built: the optional
language-model coach (to be switched on per person from an admin page). The design and the reasons are in
`docs/coaching-architecture.md`.

## Deploying on one machine

The plan this is written for: **the chess server, the sign-in (IAM) service and the central MySQL server all on one machine**,
each its own process, with nginx in front.

```
internet ──► nginx :443 ──► chess-server 127.0.0.1:8080 ──► MySQL 127.0.0.1:3306 (database "chess")
                │                │
                │                └──► Stockfish ×3 (child processes)
                └──────────────► IAM service (its own port, its own database)
```

What `deploy/` has (read `deploy/chess.env.example` first; every line is explained):

| File | What it is |
|---|---|
| `mysql-setup.sql` | The database and the two users. It touches nothing else on the MySQL server |
| `chess.env.example` | The server's settings for this setup, ready to copy to `/etc/chess/chess.env` |
| `chess-coach.service` | The coach's worker as a second systemd unit (`chess-server worker`), reading the same environment file, niced |
| `chess.service` | A systemd unit: restarts on failure, a 30 second graceful stop (live matches are flushed to MySQL), hardened |
| `nginx.conf` | TLS, the WebSocket upgrade, request and connection limits, the API docs hidden |
| `backup.sh` | A nightly `mysqldump --single-transaction`, keeping 14 |

**Building needs three repositories side by side**, because logging and the IAM client come from separate ones:
`ChessPlatform/`, `logbook/` and `IAM/` in the same folder (`logbook = { path = "../logbook" }` and
`iam-client = { path = "../IAM/crates/iam-client" }`). Once they are pushed to a git server, change those lines to
`git = "..."` and the build no longer needs the folders. (Only the `iam-client` crate of `iam-rs` is used: this server
depends on the IAM service's documented contract, not on its code or its database.)

The steps, in order: create the database (`mysql-setup.sql`); build (`cargo build --release -p server`) and copy
`target/release/chess-server` to `/opt/chess/`; write `/etc/chess/chess.env`; run `chess-server migrate` once with the
`chess_migrate` URL; `systemctl enable --now chess`; put `nginx.conf` in place; check `curl localhost:8080/api/v1/health`
shows engine `UP` and database `UP`. To upgrade: back up, stop, run `chess-server migrate`, replace the binary, start.

**Sharing the machine.** MySQL allows 151 connections by default, shared by everything that uses it: this server keeps up to
`CHESS_DB_MAX_CONNECTIONS` (10). Stockfish is the hungry part: the three processes use `CHESS_ANALYSIS_THREADS` (2) plus one
each for moves and review, and a deep analysis keeps a core busy, so leave cores for MySQL and the IAM service. The daily puzzle
job runs at 03:00 UTC for that reason.

**Two things to know before this goes on the internet:**

1. **Sign-in must be the real one.** With `CHESS_PUBLIC_FACING=true` the server refuses to start with the fake development
   sign-in, and refuses to start with no sign-in setting at all, so you cannot expose it by accident. Use
   `CHESS_AUTH=iam` with the IAM service's `https` address (see "Connecting the real IAM service"). That adapter is written and
   tested against a stand-in for the IAM service, **not against the real one**: try it once against the real one before
   trusting it with friends.
2. `nginx.conf` and `chess.service` are written for Linux and have **not been run**: the machine this was built on has neither.
   Check them with `nginx -t` and `systemd-analyze verify`. Everything else in `deploy/` was run: the SQL script, the
   data-only user, the refusals above, and the migration step.

## Scaling

Nothing here needs to change when there are more users, until one machine is full. What to do, in order:

1. **A bigger machine.** More cores for Stockfish (`CHESS_ANALYSIS_THREADS`), more memory for MySQL (`innodb_buffer_pool_size`),
   more `CHESS_DB_MAX_CONNECTIONS` if requests wait for a connection.
2. **MySQL on its own machine.** Change the host in `CHESS_DATABASE_URL`, create the same two users for the chess machine's
   address, and turn on TLS (`?ssl-mode=required` on the URL). Nothing else changes.
3. **More than one chess server.** Games, puzzles, history and the web board are stateless, because everything is in MySQL and
   a stale copy is refused by version, so any instance can answer any request. **A live match is the exception:** its clock is a
   task in one process. So each instance has its own `CHESS_INSTANCE_ID`, and **every match id starts with the instance that
   runs it** (`two-0f3a…`). A load balancer sends requests about a match to that instance by the start of its id; the example is
   at the bottom of `deploy/nginx.conf`. An instance never runs another's live match (it logs a warning and answers 404, so a
   mistake in the routing is visible); a match that has ended can be read from any instance. The daily puzzle job can run on
   every instance: the database lets one of them do each person's day.
4. **If an instance dies,** its live matches wait in the database; start it again and it brings them back (`chess-server`
   does this at start). A different instance does **not** take them over automatically: that needs a lease on each match, and is
   not built.

What was **not** measured: this has not been load tested. The numbers that matter to measure first are Stockfish's time per
search under many players (`chess-engine.log` has it), and how many WebSockets one process holds (each is one task, one file
descriptor; systemd allows 65,536).

## Sign-in

This service does **not** log anyone in. It keeps no passwords and no sessions. People sign in with the separate IAM
service, which gives them a token, and the web board sends it as `Authorization: Bearer <token>`. This service asks a
`TokenVerifier` "whose token is this?" and nothing more. The verifier is the one place that knows the IAM service's token
format (`crates/server/src/auth.rs`): `IamVerifier` for the real service, `DevVerifier` for the fake.

| `CHESS_AUTH` | What happens |
|---|---|
| `off` | Nobody signs in. Every game is open to anyone who can reach the server. Fine on your own machine |
| `dev` | **Fake** sign-in for building and testing. The token `dev-alice` is the person `alice`. Anyone can be anyone |
| `iam` | The real sign-in: tokens made by the IAM service, checked against its published keys. Allowed on any address. Needs `CHESS_IAM_ISSUER` |
| unset | `off` if the server listens on this machine alone, otherwise the server **refuses to start** |

The server refuses the combinations that would leave it open by accident. With the server on a public address
(`CHESS_BIND_ADDRESS=0.0.0.0`), `CHESS_AUTH` unset or `dev` stops it with a message saying why. Say `CHESS_AUTH=off`
explicitly to run open on purpose (it then logs a warning). `CHESS_AUTH=iam` without `CHESS_IAM_ISSUER`, with
`CHESS_IAM_INTROSPECT=always` and no API client, or (on a public address or behind a proxy) with an issuer that is not
`https`, also stops the server before it listens.

With sign-in on:

* Every game route needs a token. No token, a bad token, or an expired one is a **401** with the usual error body and
  `WWW-Authenticate: Bearer`. Health, `/me`, the web board and the docs stay open. With `iam`, if the IAM service cannot be
  reached **and** no key of it is cached, the answer is **503** (with `Retry-After`, and no `WWW-Authenticate`), never "allow".
* **A game belongs to the person who created it.** Anyone else gets 404, exactly as for a game that does not exist, so the
  API does not reveal which game ids are real. The owner is the token's subject, the IAM service's id for the person.
* The timing log names the user: `HTTP POST /api/v1/games/<id>/moves -> 200 total=507ms user=alice`.
* The web board shows a sign-in box when it is needed (`/me` says so), keeps the token in the browser, sends it with every
  call, and drops it with a message if the server refuses it. With `iam` the box is a **Sign in** button that does the real
  thing (below).

Try it:

```bash
CHESS_AUTH=dev ./run.sh
curl -X POST localhost:8080/api/v1/games -H 'Authorization: Bearer dev-alice' -H 'Content-Type: application/json' -d '{"mode":"SANDBOX"}'
```

### Connecting the real IAM service

The adapter is written: `CHESS_AUTH=iam`. It follows `docs/CONTRACT.md` of the IAM repository (`iam-rs`) and nothing else:
this server never reads the IAM service's code or database, and the IAM service never reads this one's.

**On the IAM machine, once** (with the IAM CLI, see its README): register the application (`chess`, audience `chess`), its
browser client (`chess-web`, public, scopes `openid profile chess`, **redirect addresses exactly as the board is reached**, for
example `https://chess.example.com/`; the board sends `origin + path`, so `https://chess.example.com` and
`https://chess.example.com/` are different), allow the board's origin to call the IAM service from a browser (the IAM service
answers CORS for the origins of the registered redirect addresses), give people access to the application, and, only if you want
`CHESS_IAM_INTROSPECT=always`, its confidential client (`chess-api`).

**Here:** set `CHESS_AUTH=iam` and `CHESS_IAM_ISSUER` (see the settings table and `deploy/chess.env.example`).

What the server does with a token (`crates/iam-client`, a small library any application can use):

* The algorithm is **pinned to ES256**. A token whose header says `none`, `HS256`, `RS256` or anything else is refused before
  any key is looked at, and the header's `typ` must be `at+jwt`.
* The key comes from the IAM service's published key set (`{issuer}/oauth2/jwks`), picked by `kid`. Only EC P-256 signing keys
  are used. The set is kept for its `Cache-Control: max-age`. An unknown `kid` makes the server fetch it again, but never
  more than once a minute, so a stream of garbage tokens cannot flood the IAM service. If a fetch fails the cached keys keep
  working. With nothing cached the answer is **503**, never "allow".
* `iss` must match exactly, `aud` must contain `CHESS_IAM_AUDIENCE` (a string or a list), `exp` and `nbf` are checked with 30
  seconds of clock skew, and `sub` must be there. The person is `sub`: games belong to it. The display name is the `name` claim.
* With `CHESS_IAM_INTROSPECT=always` it also asks `POST {issuer}/api/iam/v1/token/introspect` (HTTP Basic, the API client) about
  every token. A yes is remembered for at most 30 seconds, a no for at most 5, an outage never. After 5 failures in a row the
  calls pause for 10 seconds instead of making every request wait. While the IAM service cannot be reached, every request is
  a 503.

The web board signs in with Authorization Code + PKCE, as the contract describes: **Sign in** sends the browser to
`authorizeUrl`; coming back with `?code=&state=` it checks `state`, trades the code at `tokenUrl`, keeps the tokens, and
removes the answer from the address bar. It renews the access token a little before it runs out and, on a 401, once; the new
refresh token replaces the old one (an old one used again would end the whole sign-in, so two requests that fail together
share one refresh, and two tabs take turns). **Sign out** gives the refresh token up at `revokeUrl` and then goes to
`logoutUrl`, which ends the IAM session and brings the person back. Everything it needs comes from `/me` (`iam`: issuer, client
id, scope and the four addresses; nothing secret). The tokens are kept in the browser's `localStorage`, as the existing
board always kept its token, so a script injected into the page could read them: the board builds all its text with
`textContent`, never `innerHTML`, which is what keeps that door shut.

**What is verified, and what is not.** The adapter and the library are tested against a fake IAM service that signs real ES256
tokens (see "Tests"): the good token, expiry, wrong issuer and audience, tampering, every algorithm trick, a key rotation, the
IAM service being down with and without cached keys, and the live check. **Not verified:** the real IAM service (so the
claim names, the `typ`, the key set format and the CORS answers are as `CONTRACT.md` says and not as seen), and the browser
flow in a real browser. The page's sign-in code was run against a scripted stand-in for the browser and the IAM service (the
whole code exchange, refresh and sign-out), which is not the same as clicking through it.

The WebSocket of the two-player matches does not need anything more from the IAM service: it uses a one-use ticket that
this service makes for a person who has already shown a good token.

## Logs

Logging comes from the **`logbook`** framework, which lives in its own repository next to this one (`../logbook`, used as a
path dependency: `logbook = { path = "../logbook" }` in `Cargo.toml`). Its README explains the framework; this is how this
server uses it.

Four logs, each its own file in `CHESS_LOG_DIR`, so you can read the one you want:

| File | What goes in it |
|---|---|
| `chess-access.log` | **one line per API call** with how long it took, and one per WebSocket open and close |
| `chess-app.log` | start-up, warnings, errors, and (when switched on) the result of the `if` checks that are logged |
| `chess-jobs.log` | **scheduled and background work**: each person's daily puzzle run, housekeeping, the review passes that run after a move |
| `chess-engine.log` | Stockfish launches, and every slow, failed, cancelled or timed-out search (and every search with `RUST_LOG=info,engine=debug`) |

Every line has the same shape, in every file and on the console. The first three columns are fixed:

```text
2026-12-06T16:51:03.513+05:30 INFO  ACCESS rid=459fc5ea http - POST /api/v1/games/<id>/moves -> 200 510ms user=erin ip=127.0.0.1
2026-12-06T16:51:03.512+05:30 INFO  ENGINE rid=459fc5ea search - lane=play ok queued=0ms ran=508ms limit='go movetime 500' ...
2026-12-06T16:50:54.123+05:30 INFO  JOB    rid=725d20a2 puzzles - run done user=carol games=1 made=2 took=293ms
2026-12-06T16:51:03.632+05:30 WARN  APP    rid=88154782 middleware - CORS: refused a request from the origin http://evil.example
```

timestamp (ISO-8601 with the offset, so lines sort as text) · level · category · `rid` · component · message and `key=value`
fields. `rid` is the request id, the same on every line one request causes in every file, and on the `X-Request-Id` response
header (browser dev tools, Network tab). A puzzle run or a review pass has an id of its own, shared by its lines in
`chess-jobs.log` and its searches in `chess-engine.log`. Filtering is plain text work:

```bash
grep ' WARN  ' logs/*.log                          # every warning, from every log
grep 'rid=459fc5ea' logs/*.log | sort              # everything one request caused, in time order
grep ' SLOW' logs/chess-access.log                 # slow requests (3 s or more; a search is slow at 2 s queued or 5 s run)
awk '$3 == "JOB"' logs/chess-jobs.log              # one category
awk '$1 >= "2026-12-06T16:00" && $1 < "2026-12-06T17:00"' logs/chess-app.log   # an hour
grep 'puzzles - run' logs/chess-jobs.log           # who had their puzzles made, and how long it took
```

**The console shows the app and jobs logs.** The per-request timing lines and the engine timings go to their files only, so
the terminal stays readable (`CHESS_LOG_CONSOLE=app,jobs,access` brings them back; `CHESS_LOG_CONSOLE=` shows nothing).

**Which way did the `if` go?** The `branch!` macro writes `BRANCH <name> -> true|false` and returns the condition, so it sits
inside an `if` without changing it. It is used where a decision matters: whether sign-in is required, whether a game came from
memory or from MySQL, whether CORS let an origin in, whether a match belongs to this instance, and **every reason a puzzle is
rejected** (`puzzle.skip.opening`, `.already_lost`, `.still_winning`, `.ambiguous`, ...). These lines are off by default. Switch
them on for the files with `RUST_LOG=info,branch=debug`, then `grep BRANCH logs/chess-app.log`.

A health check that succeeds quickly is not written to the access log (the board asks every few seconds); one that fails or is
slow is. Secrets in a URL (a WebSocket ticket, a token) are written as `***`. Slow database statements (over 300 ms) are
written by the database library to the app log.

Each file is rolled daily and at 10 MB, kept 14 days, at most 200 MB per log. The name of the current file never changes, so
`tail -f logs/chess-access.log` works.

## Tests

```bash
cargo test --workspace     # 445 tests (plus one ignored: the Lichess measurement). The 8 that need MySQL, and those that need Stockfish, say so and pass trivially if absent The ones that need Stockfish are skipped, and say so, if none is installed
cargo clippy --workspace --all-targets
cargo fmt -p server -p chess-core -p engine -p coach --check   # not --all: that would also walk the iam-rs repository (a path dependency)
```

The API tests are the Java suites ported one for one (no engine, scripted engine, automatic review, real Stockfish), plus
new ones for the log files, the request ids, a client that hangs up (over a real TCP connection), and sign-in (tokens,
ownership, the startup refusals, a stand-in for the IAM verifier, and the real IAM adapter against a fake IAM service that signs real
ES256 tokens: good, expired, wrong audience, tampered, the IAM service down with and without cached keys, live checks, `/me`, and the
start-up refusals), and for the matches: the rules and clocks of a match
without waiting for any real time, then two real WebSocket clients against the real server (a whole match to checkmate,
draws, resigning, a flag falling by itself, leaving and coming back, a claim after the grace period, a silent connection,
tickets, strangers, another site's page, and the API documentation).

The MySQL tests run when `CHESS_TEST_DATABASE_URL` points at a scratch database (they never delete anything, so it can be
shared and reused). Without it they are skipped and say so, and the same scenarios still run against an in-memory stand-in that only test builds contain.

```bash
mysql -u root -e "CREATE DATABASE chess_test CHARACTER SET utf8mb4 COLLATE utf8mb4_0900_as_cs; \
  CREATE USER 'chess_app'@'localhost' IDENTIFIED BY 'PASSWORD'; GRANT ALL ON chess_test.* TO 'chess_app'@'localhost';"
CHESS_TEST_DATABASE_URL='mysql://chess_app:PASSWORD@127.0.0.1:3306/chess_test' cargo test --workspace
```

What the new tests cover: one storage contract run against both stores (versions, late writes, the once-a-day claim under
eight simultaneous callers, case-sensitive names); restarts (a live match comes back with its clocks, a draw offer and its
players; an unaccepted invitation still works; a match owned by another instance is not run; games stay private); a database
that goes away and comes back; each rule of what makes a puzzle, with a scripted engine, and a game with a real missed mate on
the real Stockfish; and the puzzle API (the answer never leaves the server early); and the coach: its storage contract on both stores, the worker (finding games once, resuming after the engine fails, giving up on a game that keeps failing, skipping one that cannot be read), the API (only players see a game's analysis), and the fool's mate on the real Stockfish.

## Checking it against the Java version

Three checks, each comparing this against the Java implementation. The Java project must be built once
(`cd ../chess-platform && mvn -q package -DskipTests`).

1. **Rules.** `parity/compare.sh 150 42` plays random games, records for every position the legal moves, the SAN of each,
   the FEN after each, the checked king, the result and the reasons an illegal position is illegal, recomputes the same
   from the same FENs with the Java rules, and compares. Last run: three seeds, 135,603 positions.
2. **HTTP API.** Start both servers (Java on 8095, this one on 8090, same Stockfish), then
   `python3 -I parity/api_compare.py http://localhost:8095 http://localhost:8090`. It sends the same requests to both and
   compares 99 responses: exactly where the answer does not depend on Stockfish's choices (errors, legal moves, FENs, SAN,
   grades, the review), by shape where it does (its reply at a skill level, a multi-thread analysis).
3. The two suites of tests.

**One documented difference, in this version's favour.** In king and knight against king and knight, and king and
bishop against king and knight, the Java library declares a draw by insufficient material. These can still be mated with
cooperating play, and FIDE only calls a position dead when no series of legal moves can ever mate, so this version lets
the game continue. Both checks allow exactly that and nothing else.

## Differences from the Java version (on purpose)

* A caller that goes away cancels its search (above).
* The queue-wait cap uses a race-free claim, so a search is either started or rejected as busy, never both.
* Configuration is environment variables only, with no `application.yml`.
* Sign-in, with `GET /me` and per-person games. The web board's copy in `web-client/` has the sign-in box, so it has
  diverged from the Java project's copy.
* King-and-knight endings are not drawn (above).
* Two-player matches over a WebSocket (above) and daily puzzles, MySQL storage (the Java version keeps games in memory).
  Java has none of these, so the API comparison treats `/api/v1/matches…` and `/api/v1/puzzles…` as Rust-only, and ignores
  the `database` field of `/health`.

## Known gaps

* The IAM adapter has not met the real IAM service, and the sign-in page has not been run in a real browser (see "Connecting
  the real IAM service"). Until it has, treat the server as not ready to face the internet.
* A token revoked at the IAM service keeps working here until it expires (5 minutes by default) unless
  `CHESS_IAM_INTROSPECT=always`. Roles and permissions are not used (chess has none yet): the `iam-client` library can ask for
  them (`authorization_context`, `check`), but nothing here calls it.
* The web board keeps its tokens in `localStorage` (readable by any script that runs in the page), and a hidden tab refreshes
  its token only when it is looked at again.
* A live match is not taken over by another instance if its own instance dies (it comes back when that instance restarts).
* Not load tested. No repetition draws (the 75-move rule is there). No rematch, spectators or chat. No limit on how fast a
  connected player may send WebSocket messages (nginx limits connections, not messages).
* The review's results are worked out again when a game is opened after a restart, and a puzzle's engine search is on the
  review engine, so on a busy day the puzzles can take a while.
* Games against Stockfish never end by themselves, so the puzzle job treats one as finished after half an hour of quiet. The coach does the same.
* The coach's win-probability curve uses constants written from memory of a published fit, not re-measured here, so its accuracy figure is an index of this server's own, not a number to compare with other sites. Its mistake grades are the board's.
