-- The chess platform's tables. One database, owned by this service. The sign-in service keeps its own.
-- Everything is utf8mb4 / InnoDB, compared case- and accent-sensitively (utf8mb4_0900_as_cs): "Alice" and "alice" are
-- different people. Times are UTC. A picture of the tables is in docs/schema.md.
--
-- Every primary key is a BIGINT, and no two rows of any two tables share one. Each account has a row in `users` with the
-- block of numbers it is using. Every row written for that person takes the next number of the block, whichever table it
-- goes in, so a table that one day joins two others can refer to either by number alone. Rows that belong to nobody in
-- particular (jobs, a game's analysis) use the account '@system'. The key column is `pk`, or `id` where the row's own name
-- is already a number; the text ids the API shows (`games.id`, `matches.id`, ...) are unique keys.

-- Where the next block starts. One row. Numbers below 1000000 are never handed out.
CREATE TABLE id_allocator (
  id          BIGINT UNSIGNED NOT NULL,
  next_start  BIGINT UNSIGNED NOT NULL,
  PRIMARY KEY (id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_as_cs;

CREATE TABLE users (
  id          BIGINT UNSIGNED NOT NULL,              -- the first number of the person's first block
  subject     VARCHAR(128)    NOT NULL,              -- the sign-in service's id for the person, or '@system'
  range_start BIGINT UNSIGNED NOT NULL,              -- the block in use
  range_end   BIGINT UNSIGNED NOT NULL,              -- the last number of it (included)
  last_used   BIGINT UNSIGNED NOT NULL,
  block_size  BIGINT UNSIGNED NOT NULL,              -- how many numbers the next block will have
  created_at  DATETIME(3)     NOT NULL,
  PRIMARY KEY (id),
  UNIQUE KEY ux_users_subject (subject)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_as_cs;

CREATE TABLE user_id_ranges (
  id          BIGINT UNSIGNED NOT NULL,
  user_id     BIGINT UNSIGNED NOT NULL,
  range_start BIGINT UNSIGNED NOT NULL,
  range_end   BIGINT UNSIGNED NOT NULL,
  created_at  DATETIME(3)     NOT NULL,
  PRIMARY KEY (id),
  UNIQUE KEY ux_user_id_ranges_start (range_start),
  KEY ix_user_id_ranges_user (user_id, range_start)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_as_cs;

-- Games against Stockfish and analysis boards. The moves are a JSON list; the positions are replayed from the start FEN
-- when a game is loaded, so nothing is stored twice.
CREATE TABLE games (
  pk BIGINT UNSIGNED NOT NULL,
  id             CHAR(36)        NOT NULL,
  owner          VARCHAR(128)    NULL,                -- the sign-in service's id for the person; NULL if sign-in was off
  mode           VARCHAR(8)      NOT NULL,            -- PLAY | SANDBOX
  human_color    VARCHAR(5)      NOT NULL,
  skill_level    TINYINT UNSIGNED NULL,
  start_fen      VARCHAR(100)    NOT NULL,
  fen            VARCHAR(100)    NOT NULL,
  moves          JSON            NOT NULL,            -- [{"u":"e2e4","s":"e4","c":"Best"|null}]
  result_outcome VARCHAR(10)     NULL,                -- a recorded result (resignation, or the result of an analysed match)
  result_reason  VARCHAR(24)     NULL,
  version        BIGINT UNSIGNED NOT NULL DEFAULT 0,  -- bumped on every write; a stale writer is refused
  created_at     DATETIME(3)     NOT NULL,
  updated_at     DATETIME(3)     NOT NULL,
  analysis       MEDIUMTEXT      NULL,                -- JSON: the lines and grade of the last manual analysis
  turn_started_at DATETIME(3)    NULL,                -- when the position was reached, for timing the next move
  PRIMARY KEY (pk),
  UNIQUE KEY ux_games_id (id),
  KEY ix_games_owner (owner, updated_at),
  KEY ix_games_updated (updated_at)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_as_cs;

-- Two-player matches. A live match is run by one server process (`instance`); this row is what survives a restart.
CREATE TABLE matches (
  pk BIGINT UNSIGNED NOT NULL,
  id             VARCHAR(48)     NOT NULL,                  -- '<instance>-<32 hex>'
  instance       VARCHAR(12)     NOT NULL,
  status         VARCHAR(12)     NOT NULL,            -- WAITING | IN_PROGRESS | FINISHED | ABORTED
  initial_ms     INT UNSIGNED    NULL,                -- both NULL for an untimed match
  increment_ms   INT UNSIGNED    NULL,
  white_subject  VARCHAR(128)    NULL,
  white_name     VARCHAR(128)    NULL,
  black_subject  VARCHAR(128)    NULL,
  black_name     VARCHAR(128)    NULL,
  start_fen      VARCHAR(100)    NOT NULL,
  moves          JSON            NOT NULL,
  result_outcome VARCHAR(10)     NULL,
  result_reason  VARCHAR(24)     NULL,
  white_ms       INT UNSIGNED    NOT NULL DEFAULT 0,  -- time left on each clock when this row was written
  black_ms       INT UNSIGNED    NOT NULL DEFAULT 0,
  running        VARCHAR(5)      NULL,                -- the side whose clock was running, if one was
  draw_offer     VARCHAR(5)      NULL,
  seq            BIGINT UNSIGNED NOT NULL,            -- writes can arrive late; only a newer one is kept
  created_at     DATETIME(3)     NOT NULL,
  updated_at     DATETIME(3)     NOT NULL,
  finished_at    DATETIME(3)     NULL,
  PRIMARY KEY (pk),
  UNIQUE KEY ux_matches_id (id),
  KEY ix_matches_live (instance, status),
  KEY ix_matches_white (white_subject, status, finished_at),
  KEY ix_matches_black (black_subject, status, finished_at),
  KEY ix_matches_finished (status, finished_at)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_as_cs;

-- What each person likes their board to look like and how it behaves.
--
-- One row per person and entity (BOARD, PIECES, ON_BOARD, MOVEMENT). `bits` holds every setting of that entity, each in
-- bits of its own, XOR the entity's defaults: a zero is "all defaults", so a setting added later reads as its default
-- for rows written before it existed, with no data migration. Which bit means what is the table `FIELDS` in
-- crates/server/src/settings.rs, and a test there pins it. A new entity is a new row kind, not a new column.
CREATE TABLE user_settings (
  pk BIGINT UNSIGNED NOT NULL,
  subject     VARCHAR(128)  NOT NULL,                -- the sign-in service's id for the person
  entity      VARCHAR(12)   NOT NULL,                -- BOARD | PIECES | ON_BOARD | MOVEMENT
  bits        INT UNSIGNED  NOT NULL DEFAULT 0,
  updated_at  DATETIME(3)   NOT NULL,
  PRIMARY KEY (pk),
  UNIQUE KEY ux_user_settings_key (subject, entity)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_as_cs;

-- Puzzles taken from a person's own games: the position before a move they played badly, and what to play instead.
CREATE TABLE puzzles (
  pk BIGINT UNSIGNED NOT NULL,
  id            CHAR(36)      NOT NULL,
  subject       VARCHAR(128)  NOT NULL,
  source_kind   VARCHAR(8)    NOT NULL,               -- MATCH | GAME
  source_id     VARCHAR(48)   NOT NULL,
  ply           INT UNSIGNED  NOT NULL,               -- index of the move in the game, from 0
  game_date     DATE          NOT NULL,               -- when that game was played
  fen           VARCHAR(100)  NOT NULL,               -- the position, with the person to move
  side          VARCHAR(5)    NOT NULL,
  played_uci    VARCHAR(8)    NOT NULL,
  played_san    VARCHAR(16)   NOT NULL,
  kind          VARCHAR(16)   NOT NULL,               -- MISSED_MATE | BLUNDER | MISTAKE | INACCURACY
  loss_cp       INT           NOT NULL,
  solution_uci  VARCHAR(8)    NOT NULL,
  solution_san  VARCHAR(16)   NOT NULL,
  accepted      JSON          NOT NULL,               -- every move that solves it (the best, and any as good)
  line_san      JSON          NOT NULL,               -- the best line, to show once it is solved
  depth         SMALLINT UNSIGNED NOT NULL,
  status        VARCHAR(8)    NOT NULL DEFAULT 'NEW', -- NEW | SOLVED | GAVE_UP
  attempts      INT UNSIGNED  NOT NULL DEFAULT 0,
  created_for   DATE          NOT NULL,               -- the day's run that made it
  created_at    DATETIME(3)   NOT NULL,
  solved_at     DATETIME(3)   NULL,
  PRIMARY KEY (pk),
  UNIQUE KEY ux_puzzles_id (id),
  UNIQUE KEY ux_puzzle_source (subject, source_kind, source_id, ply),
  KEY ix_puzzles_user (subject, status, created_for)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_as_cs;

-- Which games have been looked at for a person, so no game is searched twice.
CREATE TABLE puzzle_scans (
  pk BIGINT UNSIGNED NOT NULL,
  subject      VARCHAR(128)  NOT NULL,
  source_kind  VARCHAR(8)    NOT NULL,
  source_id    VARCHAR(48)   NOT NULL,
  scanned_at   DATETIME(3)   NOT NULL,
  found        INT UNSIGNED  NOT NULL,
  PRIMARY KEY (pk),
  UNIQUE KEY ux_puzzle_scans_key (subject, source_kind, source_id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_as_cs;

-- The once-a-day rule. One row per person. A run claims the day with a single conditional UPDATE, so two servers (or two
-- ticks) can never both run it.
CREATE TABLE puzzle_runs (
  pk BIGINT UNSIGNED NOT NULL,
  subject            VARCHAR(128)  NOT NULL,
  last_run_date      DATE          NOT NULL,
  previous_run_date  DATE          NOT NULL,
  status             VARCHAR(8)    NOT NULL,          -- RUNNING | DONE | FAILED
  started_at         DATETIME(3)   NOT NULL,
  finished_at        DATETIME(3)   NULL,
  games_scanned      INT UNSIGNED  NOT NULL DEFAULT 0,
  puzzles_made       INT UNSIGNED  NOT NULL DEFAULT 0,
  message            VARCHAR(255)  NULL,
  PRIMARY KEY (pk),
  UNIQUE KEY ux_puzzle_runs_key (subject)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_as_cs;

-- One evaluation per game and position. The oldest are dropped past a limit (see MAX_REVIEWED_POSITIONS).
CREATE TABLE game_evals (
  pk       BIGINT UNSIGNED NOT NULL,
  game_id  CHAR(36)        NOT NULL,
  fen      VARCHAR(100)    NOT NULL,
  eval     TEXT            NOT NULL,
  PRIMARY KEY (pk),
  UNIQUE KEY ux_game_evals_key (game_id, fen)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_as_cs;

-- The automatic review of a game. A pass holds it until `lease_until`, renewing as it goes, so a server that dies leaves
-- nothing stuck. `again` says the game changed while the pass was running.
CREATE TABLE game_reviews (
  pk          BIGINT UNSIGNED NOT NULL,
  game_id     CHAR(36)        NOT NULL,
  lease_until DATETIME(3)     NULL,
  again       TINYINT(1)      NOT NULL DEFAULT 0,
  error       VARCHAR(500)    NULL,
  PRIMARY KEY (pk),
  UNIQUE KEY ux_game_reviews_game (game_id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_as_cs;

-- A ticket is kept as its SHA-256, so reading the table does not hand anyone a working one.
CREATE TABLE ws_tickets (
  pk          BIGINT UNSIGNED NOT NULL,
  ticket_hash CHAR(64)        NOT NULL,
  subject     VARCHAR(128)    NOT NULL,
  match_id    VARCHAR(48)     NOT NULL,
  expires_at  DATETIME(3)     NOT NULL,
  PRIMARY KEY (pk),
  UNIQUE KEY ux_ws_tickets_hash (ticket_hash),
  KEY ix_ws_tickets_expiry (expires_at)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_as_cs;

-- The queue. One row per piece of work. `dedupe_key` is unique, so asking for the same work twice is harmless and a game
-- that was given up on is not queued again. A worker takes a job with `FOR UPDATE SKIP LOCKED` and holds it for `lease_until`;
-- a worker that dies simply stops renewing it, and the job becomes due again.
CREATE TABLE coach_job (
  id           BIGINT UNSIGNED NOT NULL,
  kind         VARCHAR(16)     NOT NULL,                  -- ANALYSE_GAME
  dedupe_key   VARCHAR(96)     NOT NULL,                  -- 'analyse_game:<MATCH|GAME>:<id>:v<analysis version>'
  source_kind  VARCHAR(8)      NOT NULL,                  -- MATCH | GAME
  source_id    VARCHAR(48)     NOT NULL,
  priority     TINYINT UNSIGNED NOT NULL,                 -- 0 first
  status       VARCHAR(8)      NOT NULL,                  -- PENDING | RUNNING | RETRY | DONE | DEAD
  attempts     INT UNSIGNED    NOT NULL DEFAULT 0,        -- how many times it has been taken
  run_after    DATETIME(3)     NOT NULL,
  lease_until  DATETIME(3)     NULL,
  locked_by    VARCHAR(48)     NULL,
  checkpoint   MEDIUMTEXT      NULL,                      -- what an earlier attempt got through; only the worker reads it
  last_error   VARCHAR(255)    NULL,
  created_at   DATETIME(3)     NOT NULL,
  updated_at   DATETIME(3)     NOT NULL,
  PRIMARY KEY (id),
  UNIQUE KEY ux_coach_job_key (dedupe_key),
  KEY ix_coach_job_due (status, priority, run_after)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_as_cs;

-- The result for one game and one analysis version. Written by replacing, so writing it twice leaves one row. The moves and
-- positions are not copied: the game itself is the record of those. The people are copied (they never change) so a person's
-- games can be found without joining two tables.
CREATE TABLE coach_analysis (
  pk BIGINT UNSIGNED NOT NULL,
  source_kind    VARCHAR(8)       NOT NULL,               -- MATCH | GAME
  source_id      VARCHAR(48)      NOT NULL,
  version        SMALLINT UNSIGNED NOT NULL,              -- the analysis version; see the coach crate
  status         VARCHAR(8)       NOT NULL,               -- DONE | SKIPPED
  reason         VARCHAR(255)     NULL,                   -- why it was skipped
  depth          SMALLINT UNSIGNED NOT NULL,
  engine         VARCHAR(48)      NOT NULL,
  plies          INT UNSIGNED     NOT NULL,
  white_subject  VARCHAR(128)     NULL,                   -- NULL: the computer
  black_subject  VARCHAR(128)     NULL,
  played_at      DATETIME(3)      NOT NULL,
  evals          JSON             NULL,                   -- [{"v":cp from White's side,"b":best move,"d":depth}, ...], one per position
  summary        JSON             NULL,                   -- what the evaluations say about each side
  analysed_at    DATETIME(3)      NOT NULL,
  PRIMARY KEY (pk),
  UNIQUE KEY ux_coach_analysis_key (source_kind, source_id, version),
  KEY ix_coach_analysis_white (white_subject, played_at),
  KEY ix_coach_analysis_black (black_subject, played_at)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_as_cs;

-- One row per analysed game and analysis version: which rules classified it, and the opening features (castling, development...).
CREATE TABLE coach_classification (
  pk BIGINT UNSIGNED NOT NULL,
  source_kind    VARCHAR(8)        NOT NULL,
  source_id      VARCHAR(48)       NOT NULL,
  version        SMALLINT UNSIGNED NOT NULL,              -- the analysis version the evaluations are from
  classifier     SMALLINT UNSIGNED NOT NULL,              -- the version of the rules that made the findings
  played_at      DATETIME(3)       NOT NULL,
  classified_at  DATETIME(3)       NOT NULL,
  features       JSON              NULL,
  opponent       TINYINT UNSIGNED  NOT NULL DEFAULT 1,  -- who was played (codes as in coach_counter)
  PRIMARY KEY (pk),
  UNIQUE KEY ux_coach_classification_key (source_kind, source_id, version),
  KEY ix_coach_classification_due (classifier)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_as_cs;

-- One row per notable move of a person. A person's games are found by `subject` and date.
CREATE TABLE coach_finding (
  id           BIGINT UNSIGNED NOT NULL,
  source_kind  VARCHAR(8)        NOT NULL,
  source_id    VARCHAR(48)       NOT NULL,
  version      SMALLINT UNSIGNED NOT NULL,
  ply          SMALLINT UNSIGNED NOT NULL,                -- 1 is White's first move
  subject      VARCHAR(128)      NOT NULL,
  side         VARCHAR(5)        NOT NULL,                -- WHITE | BLACK
  uci          VARCHAR(5)        NOT NULL,
  san          VARCHAR(16)       NOT NULL,
  best_uci     VARCHAR(5)        NULL,
  best_san     VARCHAR(16)       NULL,
  phase        VARCHAR(10)       NOT NULL,                -- OPENING | MIDDLEGAME | ENDGAME
  grade        VARCHAR(10)       NOT NULL,                -- Inaccuracy | Mistake | Blunder
  cp_loss      INT               NOT NULL,
  win_loss     DOUBLE            NOT NULL,                -- percentage points of winning chances given away
  eval_before  INT               NOT NULL,                -- from the mover's side
  eval_after   INT               NOT NULL,
  played_at    DATETIME(3)       NOT NULL,
  PRIMARY KEY (id),
  UNIQUE KEY ux_coach_finding_move (source_kind, source_id, version, ply),
  KEY ix_coach_finding_person (subject, played_at)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_as_cs;

-- What a finding was. `motif` and `role` are permanent numbers (see the coach crate): 1 mate, 2 back rank, 3 piece left to be taken,
-- 4 fork, 5 pin, 6 skewer, 7 discovered attack; role 1 missed, 2 allowed. `score` is strength of evidence from the rules (0 to 100),
-- not a probability.
CREATE TABLE coach_finding_tag (
  pk BIGINT UNSIGNED NOT NULL,
  finding_id  BIGINT UNSIGNED   NOT NULL,
  motif       SMALLINT UNSIGNED NOT NULL,
  role        TINYINT UNSIGNED  NOT NULL,
  score       TINYINT UNSIGNED  NOT NULL,
  shown_by    VARCHAR(16)       NOT NULL,                 -- the move that shows it, in SAN
  squares     JSON              NOT NULL,
  basis       JSON              NOT NULL,                 -- the facts the score rests on, one sentence each
  PRIMARY KEY (pk),
  UNIQUE KEY ux_coach_finding_tag_key (finding_id, motif, role),
  KEY ix_coach_tag_motif (motif, role, finding_id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_as_cs;

-- How often a chance came up and how often it was missed, per person and game: the numbers the weakness statistics are added up from.
-- Written in the same transaction as the findings of the game and replaced with them, so a retry or a second delivery cannot count
-- twice. The statistics themselves are never stored: they are recomputed from these rows, so changing a rule never leaves a stale one.
--
-- `category`, `opponent` and `phase` are permanent numbers (see the coach crate): category 1 accuracy, 2 converting a winning
-- position, 3 defending a worse one, 100 + motif for "finding" a motif, 200 + motif for "allowing" one; opponent 1 person, 2 to 4 the
-- computer at skill 0-6, 7-13, 14-20, 5 the computer at an unrecorded strength; phase 1 opening, 2 middlegame, 3 endgame.
CREATE TABLE coach_counter (
  pk BIGINT UNSIGNED NOT NULL,
  source_kind    VARCHAR(8)        NOT NULL,
  source_id      VARCHAR(48)       NOT NULL,
  version        SMALLINT UNSIGNED NOT NULL,              -- the analysis version the evaluations are from
  subject        VARCHAR(128)      NOT NULL,
  category       SMALLINT UNSIGNED NOT NULL,
  opponent       TINYINT UNSIGNED  NOT NULL,
  phase          TINYINT UNSIGNED  NOT NULL,
  opportunities  INT UNSIGNED      NOT NULL,
  failures       INT UNSIGNED      NOT NULL,
  loss_sum       DOUBLE            NOT NULL,              -- percentage points of winning chances given away by the failures
  played_on      DATETIME(3)       NOT NULL,
  PRIMARY KEY (pk),
  UNIQUE KEY ux_coach_counter_key (source_kind, source_id, version, subject, category, opponent, phase),
  KEY ix_coach_counter_person (subject, version, played_on),
  KEY ix_coach_counter_peers (category, opponent, phase, played_on)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_as_cs;

-- How a person played each game: one row per person and game, for the style statistics. Written with the findings and counters in the
-- same transaction and replaced with them. The statistics themselves are never stored; they are added up from these rows.
-- Codes are permanent: result 1 won, 2 drawn, 3 lost (NULL when the game has no readable result); opponent as in `coach_counter`.
CREATE TABLE coach_game_style (
  pk BIGINT UNSIGNED NOT NULL,
  source_kind      VARCHAR(8)        NOT NULL,
  source_id        VARCHAR(48)       NOT NULL,
  version          SMALLINT UNSIGNED NOT NULL,
  subject          VARCHAR(128)      NOT NULL,
  white            TINYINT(1)        NOT NULL,
  opponent         TINYINT UNSIGNED  NOT NULL,
  played_on        DATETIME(3)       NOT NULL,
  result           TINYINT UNSIGNED  NULL,
  moves            SMALLINT UNSIGNED NOT NULL,            -- the person's own moves
  accuracy         DOUBLE            NULL,
  avg_think_ms     INT UNSIGNED      NULL,
  best_eval        INT               NOT NULL,            -- centipawns from the person's side; a forced mate is about 100000
  worst_eval       INT               NOT NULL,
  captures         SMALLINT UNSIGNED NOT NULL,
  queens_off_ply   SMALLINT UNSIGNED NULL,
  castled_on_move  SMALLINT UNSIGNED NULL,
  sharp_moves      SMALLINT UNSIGNED NOT NULL,
  sharp_failures   SMALLINT UNSIGNED NOT NULL,
  quiet_moves      SMALLINT UNSIGNED NOT NULL,
  quiet_failures   SMALLINT UNSIGNED NOT NULL,
  first_san        VARCHAR(12)       NULL,
  vs_san           VARCHAR(12)       NULL,
  PRIMARY KEY (pk),
  UNIQUE KEY ux_coach_game_style_key (source_kind, source_id, version, subject),
  KEY ix_coach_game_style_person (subject, version, played_on)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_as_cs;

-- Games a person brought from elsewhere (a PGN file). Every move was replayed as legal before the game was kept; the moves are
-- stored as UCI like the platform's own games. A game belongs to one person and is read by the coach for that person only, on the
-- side `white` says. `fingerprint` is what `coach::pgn::fingerprint` made of the game: one person cannot keep the same game twice.
-- The coach's own tables name these games with source_kind = 'IMPORTED' and source_id = id, and opponent code 6.
CREATE TABLE coach_import (
  pk BIGINT UNSIGNED NOT NULL,
  id            CHAR(36)      NOT NULL,
  subject       VARCHAR(128)  NOT NULL,
  white         TINYINT(1)    NOT NULL,                -- 1 if the person played White
  white_name    VARCHAR(256)  NOT NULL,                -- the names the file gave, for the list
  black_name    VARCHAR(256)  NOT NULL,
  start_fen     VARCHAR(100)  NOT NULL,
  moves         JSON          NOT NULL,                -- ["e2e4", ...]
  result        VARCHAR(10)   NOT NULL,                -- WHITE_WIN | BLACK_WIN | DRAW
  played_at     DATETIME(3)   NOT NULL,                -- the date the file gave: the person's word for it
  imported_at   DATETIME(3)   NOT NULL,
  fingerprint   CHAR(32)      NOT NULL,
  PRIMARY KEY (pk),
  UNIQUE KEY ux_coach_import_id (id),
  UNIQUE KEY ux_coach_import_game (subject, fingerprint),
  KEY ix_coach_import_person (subject, played_at)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_as_cs;

-- The weekly training plan: one per person and week (weeks start on Monday, UTC), with its items.
-- `focus` is a JSON array of what the plan works on, each with the rate it started from (coach::plan::Focus); an item points
-- at one of them by `focus_index`. Items that the coach can see being done (puzzles solved, games played) are not marked here:
-- their progress is worked out when the plan is read. Only a review, which nothing can see, is marked done by the person, and any
-- item can be skipped. `generator` names the rules that made the plan (coach::plan::GENERATOR) so a different way of choosing
-- can be told apart later.
CREATE TABLE coach_plan (
  pk BIGINT UNSIGNED NOT NULL,
  id          CHAR(36)      NOT NULL,
  subject     VARCHAR(128)  NOT NULL,
  week_start  DATE          NOT NULL,
  created_at  DATETIME(3)   NOT NULL,
  generator   VARCHAR(16)   NOT NULL,
  focus       JSON          NOT NULL,
  notes       JSON          NOT NULL,
  PRIMARY KEY (pk),
  UNIQUE KEY ux_coach_plan_id (id),
  UNIQUE KEY ux_coach_plan_week (subject, week_start)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_as_cs;

CREATE TABLE coach_plan_item (
  pk BIGINT UNSIGNED NOT NULL,
  id           CHAR(36)          NOT NULL,
  plan_id      CHAR(36)          NOT NULL,
  position     TINYINT UNSIGNED  NOT NULL,
  focus_index  TINYINT UNSIGNED  NOT NULL,
  kind         TINYINT UNSIGNED  NOT NULL,            -- 1 puzzles, 2 review, 3 play
  target       SMALLINT UNSIGNED NOT NULL,
  done_at      DATETIME(3)       NULL,
  skipped_at   DATETIME(3)       NULL,
  PRIMARY KEY (pk),
  UNIQUE KEY ux_coach_plan_item_id (id),
  KEY ix_coach_plan_item_plan (plan_id, position)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_as_cs;

-- The system account takes the first block, and the allocator starts after it. Numbers below 1000000 are never handed out.
INSERT INTO users (id, subject, range_start, range_end, last_used, block_size, created_at)
  VALUES (1000000, '@system', 1000000, 1999999, 1000001, 1000000, UTC_TIMESTAMP(3));
INSERT INTO user_id_ranges (id, user_id, range_start, range_end, created_at)
  VALUES (1000001, 1000000, 1000000, 1999999, UTC_TIMESTAMP(3));
INSERT INTO id_allocator (id, next_start) VALUES (999999, 2000000);
