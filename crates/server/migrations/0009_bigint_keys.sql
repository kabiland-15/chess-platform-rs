 -- Every primary key is a BIGINT, and no two rows of any two tables share one.
--
-- Each account has a row in `users` with the block of numbers it is using: `range_start`, `range_end`, `last_used`. Every
-- row written for that person takes the next number of the block, whichever table it goes in, so a table that one day joins
-- two others can refer to either by number alone. When a block is used up another is given (`user_id_ranges` keeps every
-- block a person has ever had). Rows that belong to nobody in particular (jobs, a game's analysis) use the account '@system'.
-- The strings the API shows (`games.id`, `matches.id`, ...) stay as they were and are now unique keys.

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

-- Rows that were there before are numbered from the system account's first block. 1000000 is its `users` row and 1000001
-- its range row.
SET @n := 1000001;

-- coach_job and coach_finding were numbered 1, 2, 3... each on their own: give them numbers no other table has.
ALTER TABLE coach_finding ADD COLUMN new_id BIGINT UNSIGNED NULL;
UPDATE coach_finding SET new_id = (@n := @n + 1);
UPDATE coach_finding_tag t JOIN coach_finding f ON f.id = t.finding_id SET t.finding_id = f.new_id;
ALTER TABLE coach_finding MODIFY id BIGINT UNSIGNED NOT NULL;
UPDATE coach_finding SET id = new_id;
ALTER TABLE coach_finding DROP COLUMN new_id;

ALTER TABLE coach_job MODIFY id BIGINT UNSIGNED NOT NULL;
UPDATE coach_job SET id = (@n := @n + 1) ORDER BY id DESC;

ALTER TABLE games ADD COLUMN pk BIGINT UNSIGNED NULL FIRST;
UPDATE games SET pk = (@n := @n + 1);
ALTER TABLE games
  DROP PRIMARY KEY,
  MODIFY pk BIGINT UNSIGNED NOT NULL,
  ADD PRIMARY KEY (pk),
  ADD UNIQUE KEY ux_games_id (id);

ALTER TABLE matches ADD COLUMN pk BIGINT UNSIGNED NULL FIRST;
UPDATE matches SET pk = (@n := @n + 1);
ALTER TABLE matches
  DROP PRIMARY KEY,
  MODIFY pk BIGINT UNSIGNED NOT NULL,
  ADD PRIMARY KEY (pk),
  ADD UNIQUE KEY ux_matches_id (id);

ALTER TABLE puzzles ADD COLUMN pk BIGINT UNSIGNED NULL FIRST;
UPDATE puzzles SET pk = (@n := @n + 1);
ALTER TABLE puzzles
  DROP PRIMARY KEY,
  MODIFY pk BIGINT UNSIGNED NOT NULL,
  ADD PRIMARY KEY (pk),
  ADD UNIQUE KEY ux_puzzles_id (id);

ALTER TABLE puzzle_scans ADD COLUMN pk BIGINT UNSIGNED NULL FIRST;
UPDATE puzzle_scans SET pk = (@n := @n + 1);
ALTER TABLE puzzle_scans
  DROP PRIMARY KEY,
  MODIFY pk BIGINT UNSIGNED NOT NULL,
  ADD PRIMARY KEY (pk),
  ADD UNIQUE KEY ux_puzzle_scans_key (subject, source_kind, source_id);

ALTER TABLE puzzle_runs ADD COLUMN pk BIGINT UNSIGNED NULL FIRST;
UPDATE puzzle_runs SET pk = (@n := @n + 1);
ALTER TABLE puzzle_runs
  DROP PRIMARY KEY,
  MODIFY pk BIGINT UNSIGNED NOT NULL,
  ADD PRIMARY KEY (pk),
  ADD UNIQUE KEY ux_puzzle_runs_key (subject);

ALTER TABLE user_settings ADD COLUMN pk BIGINT UNSIGNED NULL FIRST;
UPDATE user_settings SET pk = (@n := @n + 1);
ALTER TABLE user_settings
  DROP PRIMARY KEY,
  MODIFY pk BIGINT UNSIGNED NOT NULL,
  ADD PRIMARY KEY (pk),
  ADD UNIQUE KEY ux_user_settings_key (subject, entity);

ALTER TABLE coach_analysis ADD COLUMN pk BIGINT UNSIGNED NULL FIRST;
UPDATE coach_analysis SET pk = (@n := @n + 1);
ALTER TABLE coach_analysis
  DROP PRIMARY KEY,
  MODIFY pk BIGINT UNSIGNED NOT NULL,
  ADD PRIMARY KEY (pk),
  ADD UNIQUE KEY ux_coach_analysis_key (source_kind, source_id, version);

ALTER TABLE coach_classification ADD COLUMN pk BIGINT UNSIGNED NULL FIRST;
UPDATE coach_classification SET pk = (@n := @n + 1);
ALTER TABLE coach_classification
  DROP PRIMARY KEY,
  MODIFY pk BIGINT UNSIGNED NOT NULL,
  ADD PRIMARY KEY (pk),
  ADD UNIQUE KEY ux_coach_classification_key (source_kind, source_id, version);

ALTER TABLE coach_finding_tag ADD COLUMN pk BIGINT UNSIGNED NULL FIRST;
UPDATE coach_finding_tag SET pk = (@n := @n + 1);
ALTER TABLE coach_finding_tag
  DROP PRIMARY KEY,
  MODIFY pk BIGINT UNSIGNED NOT NULL,
  ADD PRIMARY KEY (pk),
  ADD UNIQUE KEY ux_coach_finding_tag_key (finding_id, motif, role);

ALTER TABLE coach_counter ADD COLUMN pk BIGINT UNSIGNED NULL FIRST;
UPDATE coach_counter SET pk = (@n := @n + 1);
ALTER TABLE coach_counter
  DROP PRIMARY KEY,
  MODIFY pk BIGINT UNSIGNED NOT NULL,
  ADD PRIMARY KEY (pk),
  ADD UNIQUE KEY ux_coach_counter_key (source_kind, source_id, version, subject, category, opponent, phase);

ALTER TABLE coach_game_style ADD COLUMN pk BIGINT UNSIGNED NULL FIRST;
UPDATE coach_game_style SET pk = (@n := @n + 1);
ALTER TABLE coach_game_style
  DROP PRIMARY KEY,
  MODIFY pk BIGINT UNSIGNED NOT NULL,
  ADD PRIMARY KEY (pk),
  ADD UNIQUE KEY ux_coach_game_style_key (source_kind, source_id, version, subject);

ALTER TABLE coach_import ADD COLUMN pk BIGINT UNSIGNED NULL FIRST;
UPDATE coach_import SET pk = (@n := @n + 1);
ALTER TABLE coach_import
  DROP PRIMARY KEY,
  MODIFY pk BIGINT UNSIGNED NOT NULL,
  ADD PRIMARY KEY (pk),
  ADD UNIQUE KEY ux_coach_import_id (id);

ALTER TABLE coach_plan ADD COLUMN pk BIGINT UNSIGNED NULL FIRST;
UPDATE coach_plan SET pk = (@n := @n + 1);
ALTER TABLE coach_plan
  DROP PRIMARY KEY,
  MODIFY pk BIGINT UNSIGNED NOT NULL,
  ADD PRIMARY KEY (pk),
  ADD UNIQUE KEY ux_coach_plan_id (id);

ALTER TABLE coach_plan_item ADD COLUMN pk BIGINT UNSIGNED NULL FIRST;
UPDATE coach_plan_item SET pk = (@n := @n + 1);
ALTER TABLE coach_plan_item
  DROP PRIMARY KEY,
  MODIFY pk BIGINT UNSIGNED NOT NULL,
  ADD PRIMARY KEY (pk),
  ADD UNIQUE KEY ux_coach_plan_item_id (id);

INSERT INTO users (id, subject, range_start, range_end, last_used, block_size, created_at)
  VALUES (1000000, '@system', 1000000, @n + 1000000, @n, 1000000, UTC_TIMESTAMP(3));
INSERT INTO user_id_ranges (id, user_id, range_start, range_end, created_at)
  VALUES (1000001, 1000000, 1000000, @n + 1000000, UTC_TIMESTAMP(3));
INSERT INTO id_allocator (id, next_start) VALUES (999999, @n + 1000001);
