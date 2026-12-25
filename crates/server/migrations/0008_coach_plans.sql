-- The weekly training plan: one per person and week (weeks start on Monday, UTC), with its items.
-- `focus` is a JSON array of what the plan works on, each with the rate it started from (coach::plan::Focus); an item points
-- at one of them by `focus_index`. Items that the coach can see being done (puzzles solved, games played) are not marked here:
-- their progress is worked out when the plan is read. Only a review, which nothing can see, is marked done by the person, and any
-- item can be skipped. `generator` names the rules that made the plan (coach::plan::GENERATOR) so a different way of choosing
-- can be told apart later.
CREATE TABLE coach_plan (
  id          CHAR(36)      NOT NULL,
  subject     VARCHAR(128)  NOT NULL,
  week_start  DATE          NOT NULL,
  created_at  DATETIME(3)   NOT NULL,
  generator   VARCHAR(16)   NOT NULL,
  focus       JSON          NOT NULL,
  notes       JSON          NOT NULL,
  PRIMARY KEY (id),
  UNIQUE KEY ux_coach_plan_week (subject, week_start)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_as_cs;

CREATE TABLE coach_plan_item (
  id           CHAR(36)          NOT NULL,
  plan_id      CHAR(36)          NOT NULL,
  position     TINYINT UNSIGNED  NOT NULL,
  focus_index  TINYINT UNSIGNED  NOT NULL,
  kind         TINYINT UNSIGNED  NOT NULL,            -- 1 puzzles, 2 review, 3 play
  target       SMALLINT UNSIGNED NOT NULL,
  done_at      DATETIME(3)       NULL,
  skipped_at   DATETIME(3)       NULL,
  PRIMARY KEY (id),
  KEY ix_coach_plan_item_plan (plan_id, position)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_as_cs;
