-- The coach: what the engine thought of every position of a finished game, and the queue that decides which games get looked at.
-- Utf8mb4 / InnoDB, compared case- and accent-sensitively like the other tables. Times are UTC.

-- The queue. One row per piece of work. `dedupe_key` is unique, so asking for the same work twice is harmless and a game
-- that was given up on is not queued again. A worker takes a job with `FOR UPDATE SKIP LOCKED` and holds it for `lease_until`;
-- a worker that dies simply stops renewing it, and the job becomes due again.
CREATE TABLE coach_job (
  id           BIGINT UNSIGNED NOT NULL AUTO_INCREMENT,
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
  PRIMARY KEY (source_kind, source_id, version),
  KEY ix_coach_analysis_white (white_subject, played_at),
  KEY ix_coach_analysis_black (black_subject, played_at)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_as_cs;
