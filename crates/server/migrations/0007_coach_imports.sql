-- Games a person brought from elsewhere (a PGN file). Every move was replayed as legal before the game was kept; the moves are
-- stored as UCI like the platform's own games. A game belongs to one person and is read by the coach for that person only, on the
-- side `white` says. `fingerprint` is what `coach::pgn::fingerprint` made of the game: one person cannot keep the same game twice.
-- The coach's own tables name these games with source_kind = 'IMPORTED' and source_id = id, and opponent code 6.
CREATE TABLE coach_import (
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
  PRIMARY KEY (id),
  UNIQUE KEY ux_coach_import_game (subject, fingerprint),
  KEY ix_coach_import_person (subject, played_at)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_as_cs;
