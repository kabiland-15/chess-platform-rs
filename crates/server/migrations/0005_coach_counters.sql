-- How often a chance came up and how often it was missed, per person and game: the numbers the weakness statistics are added up from.
-- Written in the same transaction as the findings of the game and replaced with them, so a retry or a second delivery cannot count
-- twice. The statistics themselves are never stored: they are recomputed from these rows, so changing a rule never leaves a stale one.
--
-- `category`, `opponent` and `phase` are permanent numbers (see the coach crate): category 1 accuracy, 2 converting a winning
-- position, 3 defending a worse one, 100 + motif for "finding" a motif, 200 + motif for "allowing" one; opponent 1 person, 2 to 4 the
-- computer at skill 0-6, 7-13, 14-20, 5 the computer at an unrecorded strength; phase 1 opening, 2 middlegame, 3 endgame.
CREATE TABLE coach_counter (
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
  PRIMARY KEY (source_kind, source_id, version, subject, category, opponent, phase),
  KEY ix_coach_counter_person (subject, version, played_on),
  KEY ix_coach_counter_peers (category, opponent, phase, played_on)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_as_cs;

-- Who the person was playing, per game: 1 a person, 2 to 4 the computer by strength, 5 the computer at an unrecorded strength.
-- Games classified before this existed are classified again (the classifier version went up), which fills it in.
ALTER TABLE coach_classification
  ADD COLUMN opponent TINYINT UNSIGNED NOT NULL DEFAULT 1 AFTER features;
