-- The coach's findings: the moves of a game that gave something away, and what each of them was (a missed mate, a piece left to be
-- taken, a fork the engine would have played...). Derived from `coach_analysis` and replaceable at any time: when the rules change
-- (`classifier` goes up) the findings are made again from the stored evaluations, without the engine.

-- One row per analysed game and analysis version: which rules classified it, and the opening features (castling, development...).
CREATE TABLE coach_classification (
  source_kind    VARCHAR(8)        NOT NULL,
  source_id      VARCHAR(48)       NOT NULL,
  version        SMALLINT UNSIGNED NOT NULL,              -- the analysis version the evaluations are from
  classifier     SMALLINT UNSIGNED NOT NULL,              -- the version of the rules that made the findings
  played_at      DATETIME(3)       NOT NULL,
  classified_at  DATETIME(3)       NOT NULL,
  features       JSON              NULL,
  PRIMARY KEY (source_kind, source_id, version),
  KEY ix_coach_classification_due (classifier)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_as_cs;

-- One row per notable move of a person. A person's games are found by `subject` and date.
CREATE TABLE coach_finding (
  id           BIGINT UNSIGNED   NOT NULL AUTO_INCREMENT,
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
  finding_id  BIGINT UNSIGNED   NOT NULL,
  motif       SMALLINT UNSIGNED NOT NULL,
  role        TINYINT UNSIGNED  NOT NULL,
  score       TINYINT UNSIGNED  NOT NULL,
  shown_by    VARCHAR(16)       NOT NULL,                 -- the move that shows it, in SAN
  squares     JSON              NOT NULL,
  basis       JSON              NOT NULL,                 -- the facts the score rests on, one sentence each
  PRIMARY KEY (finding_id, motif, role),
  KEY ix_coach_tag_motif (motif, role, finding_id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_as_cs;
