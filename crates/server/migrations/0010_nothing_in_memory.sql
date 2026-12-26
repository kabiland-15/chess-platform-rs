-- What used to live only in a server's memory: a game's manual analysis, when the person's turn began, what the automatic
-- review found, whether a review is running, and the one-use tickets that open a match's WebSocket.
ALTER TABLE games
  ADD COLUMN analysis        MEDIUMTEXT  NULL,       -- JSON: the lines and grade of the last manual analysis
  ADD COLUMN turn_started_at DATETIME(3) NULL;       -- when the position was reached, for timing the next move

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
