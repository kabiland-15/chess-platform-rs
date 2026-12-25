//! The store in MySQL.
//!
//! Every statement here is plain SQL with bound values. No SQL gets the current time from the server: the time is always
//! passed in, so a test can pick it and a server whose clock differs from the database's cannot confuse the rules.

use std::time::Duration;

use async_trait::async_trait;
use chrono::{NaiveDate, NaiveDateTime};
use sqlx::ConnectOptions;
use sqlx::mysql::{MySqlConnectOptions, MySqlPoolOptions, MySqlRow};
use sqlx::types::Json;
use sqlx::{MySqlPool, Row};

use super::*;

mod coaching;
mod ids;
mod live_state;

pub use ids::{IdRange, SYSTEM};

/// How to reach the database and how many connections to use.
#[derive(Debug, Clone)]
pub struct DatabaseSettings {
    /// `mysql://user:password@host:3306/database`
    pub url: String,
    /// The most connections this server instance keeps open. The database has its own limit (`max_connections`,
    /// 151 by default) shared by everything else that uses it, so keep this modest.
    pub max_connections: u32,
    /// How long a request waits for a free connection before giving up.
    pub acquire_timeout: Duration,
    /// How many id numbers a new account, or an extension, is given.
    pub id_block_size: u64,
    /// Give an account another block by itself when it uses one up. When off, its writes fail until someone runs
    /// `chess-server ids extend`.
    pub id_auto_extend: bool,
}

pub struct MySqlStore {
    pool: MySqlPool,
    block_size: u64,
    auto_extend: bool,
}

/// How long a statement may take before it is logged as slow.
const SLOW_STATEMENT: Duration = Duration::from_millis(300);

fn db(e: sqlx::Error) -> StoreError {
    StoreError::Unavailable(e.to_string())
}

fn corrupt(what: &str, e: impl std::fmt::Display) -> StoreError {
    StoreError::Corrupt(format!("{what}: {e}"))
}

fn epoch() -> NaiveDate {
    NaiveDate::from_ymd_opt(1970, 1, 1).expect("a date")
}

impl MySqlStore {
    pub async fn connect(settings: &DatabaseSettings) -> StoreResult<MySqlStore> {
        // A statement that takes this long is written to the application log (as a WARN from `sqlx::query`), with the
        // statement and its time, so a slow query can be found without guessing.
        let options = std::str::FromStr::from_str(&settings.url)
            .map(|o: MySqlConnectOptions| {
                o.log_slow_statements(log::LevelFilter::Warn, SLOW_STATEMENT)
            })
            .map_err(|e: sqlx::Error| StoreError::Unavailable(e.to_string()))?;
        let pool = MySqlPoolOptions::new()
            .max_connections(settings.max_connections.max(1))
            .acquire_timeout(settings.acquire_timeout)
            .idle_timeout(Duration::from_secs(300))
            // A connection is replaced now and then, so one the database has quietly dropped does not linger.
            .max_lifetime(Duration::from_secs(1800))
            .connect_with(options)
            .await
            .map_err(db)?;
        Ok(MySqlStore {
            pool,
            // Two numbers go to the account itself.
            block_size: settings.id_block_size.max(10),
            auto_extend: settings.id_auto_extend,
        })
    }

    /// The connection pool, for anything that needs to talk to the database directly.
    pub fn pool(&self) -> &MySqlPool {
        &self.pool
    }

    /// Creates or updates the tables to what this version of the server expects. Safe to run again, and safe if several
    /// servers start at once (the migrator takes a lock).
    pub async fn migrate(&self) -> StoreResult<()> {
        sqlx::migrate!("./migrations")
            .run(&self.pool)
            .await
            .map_err(|e| StoreError::Unavailable(format!("migration failed: {e}")))
    }
}

// ---------------------------------------------------------------------- rows to records

fn result_of(outcome: Option<String>, reason: Option<String>) -> Option<ResultRec> {
    match (outcome, reason) {
        (Some(outcome), Some(reason)) => Some(ResultRec { outcome, reason }),
        _ => None,
    }
}

fn seat_of(subject: Option<String>, name: Option<String>) -> Option<SeatRec> {
    subject.map(|subject| SeatRec {
        name: name.unwrap_or_else(|| subject.clone()),
        subject,
    })
}

fn game_row(row: &MySqlRow) -> Result<GameRecord, sqlx::Error> {
    let moves: Json<Vec<MoveRec>> = row.try_get("moves")?;
    Ok(GameRecord {
        id: row.try_get("id")?,
        owner: row.try_get("owner")?,
        mode: row.try_get("mode")?,
        human_color: row.try_get("human_color")?,
        skill_level: row.try_get("skill_level")?,
        start_fen: row.try_get("start_fen")?,
        fen: row.try_get("fen")?,
        moves: moves.0,
        result: result_of(
            row.try_get("result_outcome")?,
            row.try_get("result_reason")?,
        ),
        analysis: row.try_get("analysis")?,
        turn_started_at: row.try_get("turn_started_at")?,
        version: row.try_get("version")?,
        created_at: row.try_get("created_at")?,
        updated_at: row.try_get("updated_at")?,
    })
}

fn match_row(row: &MySqlRow) -> Result<MatchRecord, sqlx::Error> {
    let moves: Json<Vec<MoveRec>> = row.try_get("moves")?;
    Ok(MatchRecord {
        id: row.try_get("id")?,
        instance: row.try_get("instance")?,
        status: row.try_get("status")?,
        initial_ms: row.try_get::<Option<u32>, _>("initial_ms")?.map(u64::from),
        increment_ms: row
            .try_get::<Option<u32>, _>("increment_ms")?
            .map(u64::from),
        white: seat_of(row.try_get("white_subject")?, row.try_get("white_name")?),
        black: seat_of(row.try_get("black_subject")?, row.try_get("black_name")?),
        start_fen: row.try_get("start_fen")?,
        moves: moves.0,
        result: result_of(
            row.try_get("result_outcome")?,
            row.try_get("result_reason")?,
        ),
        white_ms: u64::from(row.try_get::<u32, _>("white_ms")?),
        black_ms: u64::from(row.try_get::<u32, _>("black_ms")?),
        running: row.try_get("running")?,
        draw_offer: row.try_get("draw_offer")?,
        seq: row.try_get("seq")?,
        created_at: row.try_get("created_at")?,
        updated_at: row.try_get("updated_at")?,
        finished_at: row.try_get("finished_at")?,
    })
}

fn puzzle_row(row: &MySqlRow) -> Result<PuzzleRecord, sqlx::Error> {
    let accepted: Json<Vec<String>> = row.try_get("accepted")?;
    let line: Json<Vec<String>> = row.try_get("line_san")?;
    Ok(PuzzleRecord {
        id: row.try_get("id")?,
        subject: row.try_get("subject")?,
        source_kind: row.try_get("source_kind")?,
        source_id: row.try_get("source_id")?,
        ply: row.try_get("ply")?,
        game_date: row.try_get("game_date")?,
        fen: row.try_get("fen")?,
        side: row.try_get("side")?,
        played_uci: row.try_get("played_uci")?,
        played_san: row.try_get("played_san")?,
        kind: row.try_get("kind")?,
        loss_cp: row.try_get("loss_cp")?,
        solution_uci: row.try_get("solution_uci")?,
        solution_san: row.try_get("solution_san")?,
        accepted: accepted.0,
        line_san: line.0,
        depth: u32::from(row.try_get::<u16, _>("depth")?),
        status: row.try_get("status")?,
        attempts: row.try_get("attempts")?,
        created_for: row.try_get("created_for")?,
        created_at: row.try_get("created_at")?,
        solved_at: row.try_get("solved_at")?,
    })
}

/// The columns of a match that change after it is made. In the upsert, each only changes if the write is newer.
const MATCH_UPDATED: [&str; 14] = [
    "status",
    "initial_ms",
    "increment_ms",
    "white_subject",
    "white_name",
    "black_subject",
    "black_name",
    "moves",
    "result_outcome",
    "result_reason",
    "white_ms",
    "black_ms",
    "running",
    "draw_offer",
];

#[async_trait]
impl Store for MySqlStore {
    async fn ping(&self) -> StoreResult<()> {
        sqlx::query("SELECT 1")
            .execute(&self.pool)
            .await
            .map(|_| ())
            .map_err(db)
    }

    // ------------------------------------------------------------------ games

    async fn insert_game(&self, g: &GameRecord) -> StoreResult<()> {
        let pk = self.next_id(g.owner.as_deref()).await?;
        sqlx::query(
            "INSERT INTO games (pk, id, owner, mode, human_color, skill_level, start_fen, fen, moves, \
             result_outcome, result_reason, version, created_at, updated_at, analysis, turn_started_at) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(pk)
        .bind(&g.id)
        .bind(&g.owner)
        .bind(&g.mode)
        .bind(&g.human_color)
        .bind(g.skill_level)
        .bind(&g.start_fen)
        .bind(&g.fen)
        .bind(Json(&g.moves))
        .bind(g.result.as_ref().map(|r| &r.outcome))
        .bind(g.result.as_ref().map(|r| &r.reason))
        .bind(g.version)
        .bind(g.created_at)
        .bind(g.updated_at)
        .bind(&g.analysis)
        .bind(g.turn_started_at)
        .execute(&self.pool)
        .await
        .map(|_| ())
        .map_err(db)
    }

    async fn update_game(&self, g: &GameRecord) -> StoreResult<u64> {
        let done = sqlx::query(
            "UPDATE games SET skill_level = ?, start_fen = ?, fen = ?, moves = ?, result_outcome = ?, \
             result_reason = ?, version = version + 1, updated_at = ?, analysis = ?, turn_started_at = ? \
             WHERE id = ? AND version = ?",
        )
        .bind(g.skill_level)
        .bind(&g.start_fen)
        .bind(&g.fen)
        .bind(Json(&g.moves))
        .bind(g.result.as_ref().map(|r| &r.outcome))
        .bind(g.result.as_ref().map(|r| &r.reason))
        .bind(g.updated_at)
        .bind(&g.analysis)
        .bind(g.turn_started_at)
        .bind(&g.id)
        .bind(g.version)
        .execute(&self.pool)
        .await
        .map_err(db)?;
        if done.rows_affected() == 1 {
            Ok(g.version + 1)
        } else {
            Err(StoreError::Conflict)
        }
    }

    async fn load_game(&self, id: &str) -> StoreResult<Option<GameRecord>> {
        let row = sqlx::query("SELECT * FROM games WHERE id = ?")
            .bind(id)
            .fetch_optional(&self.pool)
            .await
            .map_err(db)?;
        row.map(|r| game_row(&r).map_err(|e| corrupt("game", e)))
            .transpose()
    }

    async fn save_eval(&self, game_id: &str, fen: &str, eval: &str) -> StoreResult<()> {
        self.put_eval(game_id, fen, eval).await
    }

    async fn load_evals(&self, game_id: &str) -> StoreResult<Vec<(String, String)>> {
        self.get_evals(game_id).await
    }

    async fn review_request(&self, game_id: &str, now: NaiveDateTime) -> StoreResult<bool> {
        self.start_review(game_id, now).await
    }

    async fn review_continue(&self, game_id: &str, now: NaiveDateTime) -> StoreResult<bool> {
        self.go_on_reviewing(game_id, now).await
    }

    async fn review_progress(&self, game_id: &str, now: NaiveDateTime) -> StoreResult<()> {
        self.keep_review(game_id, now).await
    }

    async fn review_fail(&self, game_id: &str, error: &str) -> StoreResult<()> {
        self.end_review(game_id, error).await
    }

    async fn review_state(
        &self,
        game_id: &str,
        now: NaiveDateTime,
    ) -> StoreResult<(bool, Option<String>)> {
        self.read_review(game_id, now).await
    }

    async fn save_ticket(
        &self,
        ticket: &str,
        subject: &str,
        match_id: &str,
        expires: NaiveDateTime,
        now: NaiveDateTime,
    ) -> StoreResult<()> {
        self.put_ticket(ticket, subject, match_id, expires, now)
            .await
    }

    async fn redeem_ticket(
        &self,
        ticket: &str,
        now: NaiveDateTime,
    ) -> StoreResult<Option<(String, String)>> {
        self.take_ticket(ticket, now).await
    }

    // ------------------------------------------------------------------ matches

    async fn save_match(&self, m: &MatchRecord) -> StoreResult<()> {
        // A write that arrives after a newer one changes nothing. `seq` is assigned last so every IF sees the old value.
        let updates: Vec<String> = MATCH_UPDATED
            .iter()
            .map(|c| format!("{c} = IF(new.seq > matches.seq, new.{c}, matches.{c})"))
            .chain([
                "updated_at = IF(new.seq > matches.seq, new.updated_at, matches.updated_at)"
                    .to_string(),
                "finished_at = IF(new.seq > matches.seq, new.finished_at, matches.finished_at)"
                    .to_string(),
                "seq = GREATEST(matches.seq, new.seq)".to_string(),
            ])
            .collect();
        let sql = format!(
            "INSERT INTO matches (pk, id, instance, status, initial_ms, increment_ms, white_subject, white_name, \
             black_subject, black_name, start_fen, moves, result_outcome, result_reason, white_ms, black_ms, \
             running, draw_offer, seq, created_at, updated_at, finished_at) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?) AS new \
             ON DUPLICATE KEY UPDATE {}",
            updates.join(", ")
        );
        let known = sqlx::query("SELECT pk FROM matches WHERE id = ?")
            .bind(&m.id)
            .fetch_optional(&self.pool)
            .await
            .map_err(db)?;
        let pk: u64 = match known {
            Some(row) => row.try_get("pk").map_err(db)?,
            None => {
                let creator = m.white.as_ref().or(m.black.as_ref());
                self.next_id(creator.map(|s| s.subject.as_str())).await?
            }
        };
        sqlx::query(&sql)
            .bind(pk)
            .bind(&m.id)
            .bind(&m.instance)
            .bind(&m.status)
            .bind(m.initial_ms.map(|v| v as u32))
            .bind(m.increment_ms.map(|v| v as u32))
            .bind(m.white.as_ref().map(|s| &s.subject))
            .bind(m.white.as_ref().map(|s| &s.name))
            .bind(m.black.as_ref().map(|s| &s.subject))
            .bind(m.black.as_ref().map(|s| &s.name))
            .bind(&m.start_fen)
            .bind(Json(&m.moves))
            .bind(m.result.as_ref().map(|r| &r.outcome))
            .bind(m.result.as_ref().map(|r| &r.reason))
            .bind(m.white_ms as u32)
            .bind(m.black_ms as u32)
            .bind(&m.running)
            .bind(&m.draw_offer)
            .bind(m.seq)
            .bind(m.created_at)
            .bind(m.updated_at)
            .bind(m.finished_at)
            .execute(&self.pool)
            .await
            .map(|_| ())
            .map_err(db)
    }

    async fn load_match(&self, id: &str) -> StoreResult<Option<MatchRecord>> {
        let row = sqlx::query("SELECT * FROM matches WHERE id = ?")
            .bind(id)
            .fetch_optional(&self.pool)
            .await
            .map_err(db)?;
        row.map(|r| match_row(&r).map_err(|e| corrupt("match", e)))
            .transpose()
    }

    async fn live_matches(&self, instance: &str) -> StoreResult<Vec<MatchRecord>> {
        let rows = sqlx::query(
            "SELECT * FROM matches WHERE instance = ? AND status IN ('WAITING', 'IN_PROGRESS') ORDER BY created_at",
        )
        .bind(instance)
        .fetch_all(&self.pool)
        .await
        .map_err(db)?;
        rows.iter()
            .map(|r| match_row(r).map_err(|e| corrupt("match", e)))
            .collect()
    }

    // ------------------------------------------------------------------ puzzles

    async fn users_due(
        &self,
        today: NaiveDate,
        now: NaiveDateTime,
        limit: u32,
    ) -> StoreResult<Vec<String>> {
        let window = now - chrono::Duration::days(SCAN_WINDOW_DAYS);
        let idle = now - chrono::Duration::minutes(GAME_IDLE_MINUTES);
        let rows = sqlx::query(
            "SELECT s.subject AS subject FROM ( \
               SELECT white_subject AS subject, 'MATCH' AS k, id FROM matches \
                 WHERE status = 'FINISHED' AND white_subject IS NOT NULL AND finished_at >= ? AND JSON_LENGTH(moves) >= ? \
               UNION ALL \
               SELECT black_subject, 'MATCH', id FROM matches \
                 WHERE status = 'FINISHED' AND black_subject IS NOT NULL AND finished_at >= ? AND JSON_LENGTH(moves) >= ? \
               UNION ALL \
               SELECT owner, 'GAME', id FROM games \
                 WHERE mode = 'PLAY' AND owner IS NOT NULL AND updated_at >= ? AND updated_at <= ? AND JSON_LENGTH(moves) >= ? \
             ) s \
             LEFT JOIN puzzle_scans ps ON ps.subject = s.subject AND ps.source_kind = s.k AND ps.source_id = s.id \
             LEFT JOIN puzzle_runs r ON r.subject = s.subject \
             WHERE ps.subject IS NULL AND (r.subject IS NULL OR r.last_run_date < ?) \
             GROUP BY s.subject ORDER BY s.subject LIMIT ?",
        )
        .bind(window)
        .bind(MIN_SCANNED_PLIES)
        .bind(window)
        .bind(MIN_SCANNED_PLIES)
        .bind(window)
        .bind(idle)
        .bind(MIN_SCANNED_PLIES)
        .bind(today)
        .bind(limit)
        .fetch_all(&self.pool)
        .await
        .map_err(db)?;
        rows.iter()
            .map(|r| r.try_get::<String, _>("subject").map_err(db))
            .collect()
    }

    async fn claim_run(
        &self,
        subject: &str,
        today: NaiveDate,
        now: NaiveDateTime,
    ) -> StoreResult<bool> {
        // A row for the person, if there is none yet. It says "last run long ago", so the update below can claim it.
        let pk = self.next_id(Some(subject)).await?;
        sqlx::query(
            "INSERT IGNORE INTO puzzle_runs (pk, subject, last_run_date, previous_run_date, status, started_at) \
             VALUES (?, ?, ?, ?, 'DONE', ?)",
        )
        .bind(pk)
        .bind(subject)
        .bind(epoch())
        .bind(epoch())
        .bind(now)
        .execute(&self.pool)
        .await
        .map_err(db)?;
        // The claim itself. The WHERE is checked again under the row's lock, so of any number of callers one succeeds.
        let stale = now - chrono::Duration::minutes(STALE_RUN_MINUTES);
        let done = sqlx::query(
            "UPDATE puzzle_runs SET \
               previous_run_date = IF(last_run_date < ?, last_run_date, previous_run_date), \
               last_run_date = ?, status = 'RUNNING', started_at = ?, finished_at = NULL, \
               games_scanned = 0, puzzles_made = 0, message = NULL \
             WHERE subject = ? AND (last_run_date < ? OR (status = 'RUNNING' AND started_at < ?))",
        )
        .bind(today)
        .bind(today)
        .bind(now)
        .bind(subject)
        .bind(today)
        .bind(stale)
        .execute(&self.pool)
        .await
        .map_err(db)?;
        Ok(done.rows_affected() == 1)
    }

    async fn finish_run(
        &self,
        subject: &str,
        outcome: &RunOutcome,
        now: NaiveDateTime,
    ) -> StoreResult<()> {
        sqlx::query(
            "UPDATE puzzle_runs SET status = 'DONE', finished_at = ?, games_scanned = ?, puzzles_made = ?, message = ? \
             WHERE subject = ?",
        )
        .bind(now)
        .bind(outcome.games_scanned)
        .bind(outcome.puzzles_made)
        .bind(outcome.message.as_deref().map(|m| m.chars().take(250).collect::<String>()))
        .bind(subject)
        .execute(&self.pool)
        .await
        .map(|_| ())
        .map_err(db)
    }

    async fn release_run(
        &self,
        subject: &str,
        message: &str,
        now: NaiveDateTime,
    ) -> StoreResult<()> {
        sqlx::query(
            "UPDATE puzzle_runs SET last_run_date = previous_run_date, status = 'FAILED', finished_at = ?, message = ? \
             WHERE subject = ?",
        )
        .bind(now)
        .bind(message.chars().take(250).collect::<String>())
        .bind(subject)
        .execute(&self.pool)
        .await
        .map(|_| ())
        .map_err(db)
    }

    async fn unscanned_sources(
        &self,
        subject: &str,
        now: NaiveDateTime,
        limit: u32,
    ) -> StoreResult<Vec<SourceGame>> {
        let window = now - chrono::Duration::days(SCAN_WINDOW_DAYS);
        let idle = now - chrono::Duration::minutes(GAME_IDLE_MINUTES);
        let mut found = Vec::new();

        let rows = sqlx::query(
            "SELECT * FROM matches m WHERE m.status = 'FINISHED' AND (m.white_subject = ? OR m.black_subject = ?) \
               AND m.finished_at >= ? AND JSON_LENGTH(m.moves) >= ? \
               AND NOT EXISTS (SELECT 1 FROM puzzle_scans ps WHERE ps.subject = ? AND ps.source_kind = 'MATCH' AND ps.source_id = m.id) \
             ORDER BY m.finished_at DESC LIMIT ?",
        )
        .bind(subject)
        .bind(subject)
        .bind(window)
        .bind(MIN_SCANNED_PLIES)
        .bind(subject)
        .bind(limit)
        .fetch_all(&self.pool)
        .await
        .map_err(db)?;
        for row in &rows {
            let m = match_row(row).map_err(|e| corrupt("match", e))?;
            let color = if m.white.as_ref().is_some_and(|s| s.subject == subject) {
                "WHITE"
            } else {
                "BLACK"
            };
            found.push(SourceGame {
                kind: "MATCH".into(),
                id: m.id,
                color: color.into(),
                start_fen: m.start_fen,
                moves: m.moves,
                played_at: m.finished_at.unwrap_or(m.updated_at),
            });
        }

        let rows = sqlx::query(
            "SELECT * FROM games g WHERE g.mode = 'PLAY' AND g.owner = ? AND g.updated_at >= ? AND g.updated_at <= ? \
               AND JSON_LENGTH(g.moves) >= ? \
               AND NOT EXISTS (SELECT 1 FROM puzzle_scans ps WHERE ps.subject = ? AND ps.source_kind = 'GAME' AND ps.source_id = g.id) \
             ORDER BY g.updated_at DESC LIMIT ?",
        )
        .bind(subject)
        .bind(window)
        .bind(idle)
        .bind(MIN_SCANNED_PLIES)
        .bind(subject)
        .bind(limit)
        .fetch_all(&self.pool)
        .await
        .map_err(db)?;
        for row in &rows {
            let g = game_row(row).map_err(|e| corrupt("game", e))?;
            found.push(SourceGame {
                kind: "GAME".into(),
                id: g.id,
                color: g.human_color,
                start_fen: g.start_fen,
                moves: g.moves,
                played_at: g.updated_at,
            });
        }

        found.sort_by_key(|g| std::cmp::Reverse(g.played_at));
        found.truncate(limit as usize);
        Ok(found)
    }

    async fn mark_scanned(
        &self,
        subject: &str,
        kind: &str,
        source_id: &str,
        found: u32,
        now: NaiveDateTime,
    ) -> StoreResult<()> {
        let pk = self.next_id(Some(subject)).await?;
        sqlx::query(
            "INSERT IGNORE INTO puzzle_scans (pk, subject, source_kind, source_id, scanned_at, found) VALUES (?, ?, ?, ?, ?, ?)",
        )
        .bind(pk)
        .bind(subject)
        .bind(kind)
        .bind(source_id)
        .bind(now)
        .bind(found)
        .execute(&self.pool)
        .await
        .map(|_| ())
        .map_err(db)
    }

    async fn insert_puzzles(&self, puzzles: &[PuzzleRecord]) -> StoreResult<u32> {
        // Numbers first, so no transaction waits for a second connection.
        let mut keys = Vec::with_capacity(puzzles.len());
        for p in puzzles {
            keys.push(self.next_id(Some(&p.subject)).await?);
        }
        let mut tx = self.pool.begin().await.map_err(db)?;
        let mut stored = 0;
        for (p, pk) in puzzles.iter().zip(keys) {
            let done = sqlx::query(
                "INSERT IGNORE INTO puzzles (pk, id, subject, source_kind, source_id, ply, game_date, fen, side, played_uci, \
                 played_san, kind, loss_cp, solution_uci, solution_san, accepted, line_san, depth, status, attempts, \
                 created_for, created_at, solved_at) \
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            )
            .bind(pk)
            .bind(&p.id)
            .bind(&p.subject)
            .bind(&p.source_kind)
            .bind(&p.source_id)
            .bind(p.ply)
            .bind(p.game_date)
            .bind(&p.fen)
            .bind(&p.side)
            .bind(&p.played_uci)
            .bind(&p.played_san)
            .bind(&p.kind)
            .bind(p.loss_cp)
            .bind(&p.solution_uci)
            .bind(&p.solution_san)
            .bind(Json(&p.accepted))
            .bind(Json(&p.line_san))
            .bind(p.depth as u16)
            .bind(&p.status)
            .bind(p.attempts)
            .bind(p.created_for)
            .bind(p.created_at)
            .bind(p.solved_at)
            .execute(&mut *tx)
            .await
            .map_err(db)?;
            stored += done.rows_affected() as u32;
        }
        tx.commit().await.map_err(db)?;
        Ok(stored)
    }

    async fn next_puzzle(&self, subject: &str) -> StoreResult<Option<PuzzleRecord>> {
        let row = sqlx::query(
            "SELECT * FROM puzzles WHERE subject = ? AND status = 'NEW' \
             ORDER BY created_for ASC, \
               CASE kind WHEN 'MISSED_MATE' THEN 0 WHEN 'BLUNDER' THEN 1 WHEN 'MISTAKE' THEN 2 ELSE 3 END, \
               loss_cp DESC, created_at ASC LIMIT 1",
        )
        .bind(subject)
        .fetch_optional(&self.pool)
        .await
        .map_err(db)?;
        row.map(|r| puzzle_row(&r).map_err(|e| corrupt("puzzle", e)))
            .transpose()
    }

    async fn get_puzzle(&self, id: &str) -> StoreResult<Option<PuzzleRecord>> {
        let row = sqlx::query("SELECT * FROM puzzles WHERE id = ?")
            .bind(id)
            .fetch_optional(&self.pool)
            .await
            .map_err(db)?;
        row.map(|r| puzzle_row(&r).map_err(|e| corrupt("puzzle", e)))
            .transpose()
    }

    async fn save_puzzle_progress(
        &self,
        id: &str,
        status: &str,
        attempts: u32,
        solved_at: Option<NaiveDateTime>,
    ) -> StoreResult<()> {
        sqlx::query("UPDATE puzzles SET status = ?, attempts = ?, solved_at = ? WHERE id = ?")
            .bind(status)
            .bind(attempts)
            .bind(solved_at)
            .bind(id)
            .execute(&self.pool)
            .await
            .map(|_| ())
            .map_err(db)
    }

    async fn list_puzzles(
        &self,
        subject: &str,
        status: Option<&str>,
        limit: u32,
    ) -> StoreResult<Vec<PuzzleRecord>> {
        let rows = sqlx::query(
            "SELECT * FROM puzzles WHERE subject = ? AND (? IS NULL OR status = ?) \
             ORDER BY created_for DESC, created_at DESC LIMIT ?",
        )
        .bind(subject)
        .bind(status)
        .bind(status)
        .bind(limit)
        .fetch_all(&self.pool)
        .await
        .map_err(db)?;
        rows.iter()
            .map(|r| puzzle_row(r).map_err(|e| corrupt("puzzle", e)))
            .collect()
    }

    async fn puzzle_summary(&self, subject: &str) -> StoreResult<PuzzleSummary> {
        let mut summary = PuzzleSummary::default();
        let rows = sqlx::query(
            "SELECT status, COUNT(*) AS n FROM puzzles WHERE subject = ? GROUP BY status",
        )
        .bind(subject)
        .fetch_all(&self.pool)
        .await
        .map_err(db)?;
        for row in &rows {
            let status: String = row.try_get("status").map_err(db)?;
            let n = row.try_get::<i64, _>("n").map_err(db)? as u32;
            match status.as_str() {
                "NEW" => summary.new = n,
                "SOLVED" => summary.solved = n,
                "GAVE_UP" => summary.gave_up = n,
                _ => {}
            }
        }
        let run = sqlx::query(
            "SELECT last_run_date, status, puzzles_made FROM puzzle_runs WHERE subject = ?",
        )
        .bind(subject)
        .fetch_optional(&self.pool)
        .await
        .map_err(db)?;
        if let Some(run) = run {
            let date: NaiveDate = run.try_get("last_run_date").map_err(db)?;
            if date > epoch() {
                summary.last_run_date = Some(date);
                summary.last_run_status = Some(run.try_get("status").map_err(db)?);
                summary.last_run_puzzles = Some(run.try_get("puzzles_made").map_err(db)?);
            }
        }
        Ok(summary)
    }

    async fn load_settings(&self, subject: &str) -> StoreResult<Option<SettingsRecord>> {
        let rows =
            sqlx::query("SELECT entity, bits, updated_at FROM user_settings WHERE subject = ?")
                .bind(subject)
                .fetch_all(&self.pool)
                .await
                .map_err(db)?;
        if rows.is_empty() {
            return Ok(None);
        }
        let mut record = SettingsRecord {
            subject: subject.to_string(),
            ..SettingsRecord::default()
        };
        for row in &rows {
            let entity: String = row.try_get("entity").map_err(db)?;
            let bits: u32 = row.try_get("bits").map_err(db)?;
            let at: NaiveDateTime = row.try_get("updated_at").map_err(db)?;
            record.updated_at = record.updated_at.max(at);
            record.words.push((entity, bits));
        }
        Ok(Some(record))
    }

    async fn save_settings(&self, record: &SettingsRecord) -> StoreResult<()> {
        // All the rows or none, so a reader never sees a board from one save and pieces from another.
        let keys = self
            .ids(Some(&record.subject), record.words.len() as u64)
            .await?;
        let mut tx = self.pool.begin().await.map_err(db)?;
        for ((entity, bits), pk) in record.words.iter().zip(keys) {
            sqlx::query(
                "INSERT INTO user_settings (pk, subject, entity, bits, updated_at) VALUES (?, ?, ?, ?, ?) \
                 ON DUPLICATE KEY UPDATE bits = VALUES(bits), updated_at = VALUES(updated_at)",
            )
            .bind(pk)
            .bind(&record.subject)
            .bind(entity)
            .bind(*bits)
            .bind(record.updated_at)
            .execute(&mut *tx)
            .await
            .map_err(db)?;
        }
        tx.commit().await.map_err(db)
    }
}
