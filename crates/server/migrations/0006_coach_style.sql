-- How a person played each game: one row per person and game, for the style statistics. Written with the findings and counters in the
-- same transaction and replaced with them. The statistics themselves are never stored; they are added up from these rows.
-- Codes are permanent: result 1 won, 2 drawn, 3 lost (NULL when the game has no readable result); opponent as in `coach_counter`.
CREATE TABLE coach_game_style (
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
  PRIMARY KEY (source_kind, source_id, version, subject),
  KEY ix_coach_game_style_person (subject, version, played_on)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_as_cs;
