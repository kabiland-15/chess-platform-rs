# Database schema

MySQL 8, created by one migration: [`0001_init.sql`](../crates/server/migrations/0001_init.sql), where each table is explained.

* Every primary key is a `BIGINT`, and no two rows of any two tables share one. `users` holds each account's range.
* The lines are how the tables relate **in the code**. The database declares no foreign keys.
* `source_kind` + `source_id` point at a game, a match or an imported game.

## Accounts, ids and play

[Picture](schema/accounts-and-play.svg)

```mermaid
erDiagram
    users ||--|{ user_id_ranges : "id = user_id"
    users ||--o{ games : "subject = owner"
    users ||--o{ matches : "subject = white or black"
    users ||--o{ user_settings : "subject"
    users ||--o{ ws_tickets : "subject"
    games ||--o{ game_evals : "id = game_id"
    games ||--o| game_reviews : "id = game_id"
    matches ||--o{ ws_tickets : "id = match_id"
    id_allocator {
        bigint id PK
        bigint next_start
    }
    users {
        bigint id PK
        varchar subject UK
        bigint range_start
        bigint range_end
        bigint last_used
        bigint block_size
        datetime created_at
    }
    user_id_ranges {
        bigint id PK
        bigint user_id
        bigint range_start UK
        bigint range_end
        datetime created_at
    }
    user_settings {
        bigint *pk PK
        varchar subject UK
        varchar entity UK
        int bits
        datetime updated_at
    }
    games {
        bigint *pk PK
        char id UK
        varchar owner
        varchar mode
        varchar human_color
        tinyint skill_level
        varchar start_fen
        varchar fen
        json moves
        varchar result_outcome
        varchar result_reason
        bigint version
        datetime created_at
        datetime updated_at
        mediumtext analysis
        datetime turn_started_at
    }
    matches {
        bigint *pk PK
        varchar id UK
        varchar instance
        varchar status
        int initial_ms
        int increment_ms
        varchar white_subject
        varchar white_name
        varchar black_subject
        varchar black_name
        varchar start_fen
        json moves
        varchar result_outcome
        varchar result_reason
        int white_ms
        int black_ms
        varchar running
        varchar draw_offer
        bigint seq
        datetime created_at
        datetime updated_at
        datetime finished_at
    }
    game_evals {
        bigint *pk PK
        char game_id UK
        varchar fen UK
        text eval
    }
    game_reviews {
        bigint *pk PK
        char game_id UK
        datetime lease_until
        tinyint again
        varchar error
    }
    ws_tickets {
        bigint *pk PK
        char ticket_hash UK
        varchar subject
        varchar match_id
        datetime expires_at
    }
```

## Daily puzzles

[Picture](schema/puzzles.svg)

```mermaid
erDiagram
    users ||--o{ puzzles : "subject"
    users ||--o{ puzzle_scans : "subject"
    users ||--o{ puzzle_runs : "subject"
    games ||--o{ puzzles : "source_id"
    matches ||--o{ puzzles : "source_id"
    games ||--o{ puzzle_scans : "source_id"
    users {
        bigint id PK
        varchar subject UK
        bigint range_start
        bigint range_end
        bigint last_used
        bigint block_size
        datetime created_at
    }
    games {
        bigint *pk PK
        char id UK
        varchar owner
        varchar mode
        varchar human_color
        tinyint skill_level
        varchar start_fen
        varchar fen
        json moves
        varchar result_outcome
        varchar result_reason
        bigint version
        datetime created_at
        datetime updated_at
        mediumtext analysis
        datetime turn_started_at
    }
    matches {
        bigint *pk PK
        varchar id UK
        varchar instance
        varchar status
        int initial_ms
        int increment_ms
        varchar white_subject
        varchar white_name
        varchar black_subject
        varchar black_name
        varchar start_fen
        json moves
        varchar result_outcome
        varchar result_reason
        int white_ms
        int black_ms
        varchar running
        varchar draw_offer
        bigint seq
        datetime created_at
        datetime updated_at
        datetime finished_at
    }
    puzzles {
        bigint *pk PK
        char id UK
        varchar subject UK
        varchar source_kind UK
        varchar source_id UK
        int ply UK
        date game_date
        varchar fen
        varchar side
        varchar played_uci
        varchar played_san
        varchar kind
        int loss_cp
        varchar solution_uci
        varchar solution_san
        json accepted
        json line_san
        smallint depth
        varchar status
        int attempts
        date created_for
        datetime created_at
        datetime solved_at
    }
    puzzle_scans {
        bigint *pk PK
        varchar subject UK
        varchar source_kind UK
        varchar source_id UK
        datetime scanned_at
        int found
    }
    puzzle_runs {
        bigint *pk PK
        varchar subject UK
        date last_run_date
        date previous_run_date
        varchar status
        datetime started_at
        datetime finished_at
        int games_scanned
        int puzzles_made
        varchar message
    }
```

## Coach

[Picture](schema/coach.svg)

```mermaid
erDiagram
    users ||--o{ coach_import : "subject"
    users ||--o{ coach_finding : "subject"
    users ||--o{ coach_counter : "subject"
    users ||--o{ coach_game_style : "subject"
    users ||--o{ coach_plan : "subject"
    coach_import |o--o{ coach_analysis : "source_id"
    coach_job ||--o| coach_analysis : "source"
    coach_analysis ||--o| coach_classification : "source + version"
    coach_classification ||--o{ coach_finding : "source + version"
    coach_finding ||--o{ coach_finding_tag : "id = finding_id"
    coach_classification ||--o{ coach_counter : "source + version"
    coach_classification ||--o{ coach_game_style : "source + version"
    coach_plan ||--|{ coach_plan_item : "id = plan_id"
    users {
        bigint id PK
        varchar subject UK
        bigint range_start
        bigint range_end
        bigint last_used
        bigint block_size
        datetime created_at
    }
    coach_import {
        bigint *pk PK
        char id UK
        varchar subject UK
        tinyint white
        varchar white_name
        varchar black_name
        varchar start_fen
        json moves
        varchar result
        datetime played_at
        datetime imported_at
        char fingerprint UK
    }
    coach_job {
        bigint id PK
        varchar kind
        varchar dedupe_key UK
        varchar source_kind
        varchar source_id
        tinyint priority
        varchar status
        int attempts
        datetime run_after
        datetime lease_until
        varchar locked_by
        mediumtext checkpoint
        varchar last_error
        datetime created_at
        datetime updated_at
    }
    coach_analysis {
        bigint *pk PK
        varchar source_kind UK
        varchar source_id UK
        smallint version UK
        varchar status
        varchar reason
        smallint depth
        varchar engine
        int plies
        varchar white_subject
        varchar black_subject
        datetime played_at
        json evals
        json summary
        datetime analysed_at
    }
    coach_classification {
        bigint *pk PK
        varchar source_kind UK
        varchar source_id UK
        smallint version UK
        smallint classifier
        datetime played_at
        datetime classified_at
        json features
        tinyint opponent
    }
    coach_finding {
        bigint id PK
        varchar source_kind UK
        varchar source_id UK
        smallint version UK
        smallint ply UK
        varchar subject
        varchar side
        varchar uci
        varchar san
        varchar best_uci
        varchar best_san
        varchar phase
        varchar grade
        int cp_loss
        double win_loss
        int eval_before
        int eval_after
        datetime played_at
    }
    coach_finding_tag {
        bigint *pk PK
        bigint finding_id UK
        smallint motif UK
        tinyint role UK
        tinyint score
        varchar shown_by
        json squares
        json basis
    }
    coach_counter {
        bigint *pk PK
        varchar source_kind UK
        varchar source_id UK
        smallint version UK
        varchar subject UK
        smallint category UK
        tinyint opponent UK
        tinyint phase UK
        int opportunities
        int failures
        double loss_sum
        datetime played_on
    }
    coach_game_style {
        bigint *pk PK
        varchar source_kind UK
        varchar source_id UK
        smallint version UK
        varchar subject UK
        tinyint white
        tinyint opponent
        datetime played_on
        tinyint result
        smallint moves
        double accuracy
        int avg_think_ms
        int best_eval
        int worst_eval
        smallint captures
        smallint queens_off_ply
        smallint castled_on_move
        smallint sharp_moves
        smallint sharp_failures
        smallint quiet_moves
        smallint quiet_failures
        varchar first_san
        varchar vs_san
    }
    coach_plan {
        bigint *pk PK
        char id UK
        varchar subject UK
        date week_start UK
        datetime created_at
        varchar generator
        json focus
        json notes
    }
    coach_plan_item {
        bigint *pk PK
        char id UK
        char plan_id
        tinyint position
        tinyint focus_index
        tinyint kind
        smallint target
        datetime done_at
        datetime skipped_at
    }
```
