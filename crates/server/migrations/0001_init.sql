-- The chess platform's tables. One database, owned by this service. The sign-in service keeps its own.
-- Everything is utf8mb4 / InnoDB, and compared case- and accent-sensitively (utf8mb4_0900_as_cs): "Alice" and "alice" are different people.
-- Times are UTC.

-- Games against Stockfish and analysis boards. The moves are a JSON list; the positions are replayed from the start FEN
-- when a game is loaded, so nothing is stored twice.
CREATE TABLE games (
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
  PRIMARY KEY (id),
  KEY ix_games_owner (owner, updated_at),
  KEY ix_games_updated (updated_at)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_as_cs;

-- Two-player matches. A live match is run by one server process (`instance`); this row is what survives a restart.
CREATE TABLE matches (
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
  PRIMARY KEY (id),
  KEY ix_matches_live (instance, status),
  KEY ix_matches_white (white_subject, status, finished_at),
  KEY ix_matches_black (black_subject, status, finished_at),
  KEY ix_matches_finished (status, finished_at)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_as_cs;

-- Puzzles taken from a person's own games: the position before a move they played badly, and what to play instead.
CREATE TABLE puzzles (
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
  PRIMARY KEY (id),
  UNIQUE KEY ux_puzzle_source (subject, source_kind, source_id, ply),
  KEY ix_puzzles_user (subject, status, created_for)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_as_cs;

-- Which games have been looked at for a person, so no game is searched twice.
CREATE TABLE puzzle_scans (
  subject      VARCHAR(128)  NOT NULL,
  source_kind  VARCHAR(8)    NOT NULL,
  source_id    VARCHAR(48)   NOT NULL,
  scanned_at   DATETIME(3)   NOT NULL,
  found        INT UNSIGNED  NOT NULL,
  PRIMARY KEY (subject, source_kind, source_id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_as_cs;

-- The once-a-day rule. One row per person. A run claims the day with a single conditional UPDATE, so two servers (or two
-- ticks) can never both run it.
CREATE TABLE puzzle_runs (
  subject            VARCHAR(128)  NOT NULL,
  last_run_date      DATE          NOT NULL,
  previous_run_date  DATE          NOT NULL,
  status             VARCHAR(8)    NOT NULL,          -- RUNNING | DONE | FAILED
  started_at         DATETIME(3)   NOT NULL,
  finished_at        DATETIME(3)   NULL,
  games_scanned      INT UNSIGNED  NOT NULL DEFAULT 0,
  puzzles_made       INT UNSIGNED  NOT NULL DEFAULT 0,
  message            VARCHAR(255)  NULL,
  PRIMARY KEY (subject)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_as_cs;
