//! The coach's tables in MySQL. Same behaviour as `../memory/coaching.rs`; one shared test runs against both.

use async_trait::async_trait;
use chrono::{NaiveDate, NaiveDateTime};
use coach::job::{ANALYSE_GAME, dedupe_key};
use coach::plan::{Focus, Item, Kind, Mark, Plan};
use coach::ports::{
    CounterRow, DONE, Example, ImportInfo, ImportSaved, ImportedGame, LessonGame, LessonMove,
    Opponent, PeerTotal, SKIPPED,
};
use coach::{
    AnalysisRecord, Classification, CoachStatus, CoachStore, Discovery, GameRef, GameSource,
    GameSummary, Job, NewJob, PlyEval, QueueStats, SourceMove, StoreError, StoreResult,
};
use sqlx::types::Json;
use sqlx::{Row, mysql::MySqlRow};

use super::{MySqlStore, StoreError as KeyError};

fn db(e: sqlx::Error) -> StoreError {
    StoreError::Unavailable(e.to_string())
}

fn keys(e: KeyError) -> StoreError {
    StoreError::Unavailable(e.to_string())
}

/// The two halves of a job's key around the game id, so SQL can build the key of every game itself.
fn key_parts(kind: &str, version: u32) -> (String, String) {
    let whole = dedupe_key(ANALYSE_GAME, kind, "\u{0}", version);
    let (prefix, suffix) = whole
        .split_once('\u{0}')
        .expect("the placeholder is in the key");
    (prefix.to_string(), suffix.to_string())
}

fn moves_of(json: Json<Vec<crate::store::MoveRec>>) -> Vec<SourceMove> {
    json.0
        .into_iter()
        .map(|m| SourceMove {
            uci: m.uci,
            think_ms: m.think_ms,
        })
        .collect()
}

/// The recorded result of a match or game row, when there is one the coach reads.
fn result_of(r: &MySqlRow) -> Result<Option<chess_core::Outcome>, sqlx::Error> {
    let outcome: Option<String> = r.try_get("result_outcome")?;
    let reason: Option<String> = r.try_get("result_reason")?;
    Ok(match (outcome, reason) {
        (Some(outcome), Some(reason)) => {
            crate::store::convert::parse_result(&crate::store::ResultRec { outcome, reason })
                .ok()
                .map(|r| r.outcome)
        }
        _ => None,
    })
}

const STYLE_COLUMNS: &str = "SELECT subject, white, opponent, played_on, result, moves, accuracy, avg_think_ms, best_eval, worst_eval, \
     captures, queens_off_ply, castled_on_move, sharp_moves, sharp_failures, quiet_moves, quiet_failures, first_san, vs_san \
     FROM coach_game_style";

fn style_row(r: &MySqlRow) -> StoreResult<coach::style::GameStyle> {
    let opponent: u8 = r.try_get("opponent").map_err(db)?;
    let result: Option<u8> = r.try_get("result").map_err(db)?;
    Ok(coach::style::GameStyle {
        subject: r.try_get("subject").map_err(db)?,
        white: r.try_get("white").map_err(db)?,
        opponent: Opponent::from_code(opponent)
            .ok_or_else(|| StoreError::Corrupt(format!("opponent {opponent} is not known")))?,
        played_on: r.try_get("played_on").map_err(db)?,
        result: match result {
            None => None,
            Some(c) => Some(
                coach::style::Score::from_code(c)
                    .ok_or_else(|| StoreError::Corrupt(format!("result {c} is not known")))?,
            ),
        },
        moves: r.try_get::<u16, _>("moves").map_err(db)?.into(),
        accuracy: r.try_get("accuracy").map_err(db)?,
        avg_think_ms: r.try_get("avg_think_ms").map_err(db)?,
        best_eval: r.try_get("best_eval").map_err(db)?,
        worst_eval: r.try_get("worst_eval").map_err(db)?,
        captures: r.try_get::<u16, _>("captures").map_err(db)?.into(),
        queens_off_ply: r
            .try_get::<Option<u16>, _>("queens_off_ply")
            .map_err(db)?
            .map(Into::into),
        castled_on_move: r
            .try_get::<Option<u16>, _>("castled_on_move")
            .map_err(db)?
            .map(Into::into),
        sharp_moves: r.try_get::<u16, _>("sharp_moves").map_err(db)?.into(),
        sharp_failures: r.try_get::<u16, _>("sharp_failures").map_err(db)?.into(),
        quiet_moves: r.try_get::<u16, _>("quiet_moves").map_err(db)?.into(),
        quiet_failures: r.try_get::<u16, _>("quiet_failures").map_err(db)?.into(),
        first_san: r.try_get("first_san").map_err(db)?,
        vs_san: r.try_get("vs_san").map_err(db)?,
    })
}

/// The outcome a stored result name stands for.
fn outcome_of(name: &str) -> Option<chess_core::Outcome> {
    match name {
        "WHITE_WIN" => Some(chess_core::Outcome::WhiteWin),
        "BLACK_WIN" => Some(chess_core::Outcome::BlackWin),
        "DRAW" => Some(chess_core::Outcome::Draw),
        _ => None,
    }
}

fn job_row(row: &MySqlRow) -> Result<Job, sqlx::Error> {
    Ok(Job {
        id: row.try_get("id")?,
        kind: row.try_get("kind")?,
        dedupe_key: row.try_get("dedupe_key")?,
        source_kind: row.try_get("source_kind")?,
        source_id: row.try_get("source_id")?,
        priority: row.try_get("priority")?,
        attempts: row.try_get("attempts")?,
        checkpoint: row.try_get("checkpoint")?,
    })
}

/// The SQL that lists finished games worth analysing, as `(kind, id, finished_at)`. `people` narrows it to one person's games;
/// `unqueued` leaves out games that already have a job.
fn eligible_sql(people: bool, unqueued: bool) -> String {
    let m_people = if people {
        " AND (m.white_subject = ? OR m.black_subject = ?)"
    } else {
        ""
    };
    let g_people = if people { " AND g.owner = ?" } else { "" };
    let m_job = if unqueued {
        " AND NOT EXISTS (SELECT 1 FROM coach_job j WHERE j.dedupe_key = CONCAT(?, m.id, ?))"
    } else {
        ""
    };
    let g_job = if unqueued {
        " AND NOT EXISTS (SELECT 1 FROM coach_job j WHERE j.dedupe_key = CONCAT(?, g.id, ?))"
    } else {
        ""
    };
    let i_people = if people { " AND i.subject = ?" } else { "" };
    let i_job = if unqueued {
        " AND NOT EXISTS (SELECT 1 FROM coach_job j WHERE j.dedupe_key = CONCAT(?, i.id, ?))"
    } else {
        ""
    };
    format!(
        "SELECT 'MATCH' AS kind, m.id AS id, COALESCE(m.finished_at, m.updated_at) AS finished_at FROM matches m \
         WHERE m.status = 'FINISHED' AND JSON_LENGTH(m.moves) >= ? AND COALESCE(m.finished_at, m.updated_at) >= ? AND COALESCE(m.finished_at, m.updated_at) <= ?{m_people} \
           AND NOT EXISTS (SELECT 1 FROM coach_analysis a WHERE a.source_kind = 'MATCH' AND a.source_id = m.id AND a.version = ?){m_job} \
         UNION ALL \
         SELECT 'GAME', g.id, g.updated_at FROM games g \
         WHERE g.mode = 'PLAY' AND g.owner IS NOT NULL AND JSON_LENGTH(g.moves) >= ? AND g.updated_at >= ? AND g.updated_at <= ?{g_people} \
           AND NOT EXISTS (SELECT 1 FROM coach_analysis a WHERE a.source_kind = 'GAME' AND a.source_id = g.id AND a.version = ?){g_job} \
         UNION ALL \
         SELECT 'IMPORTED', i.id, i.played_at FROM coach_import i \
         WHERE JSON_LENGTH(i.moves) >= ? AND i.played_at >= ? AND i.played_at <= ?{i_people} \
           AND NOT EXISTS (SELECT 1 FROM coach_analysis a WHERE a.source_kind = 'IMPORTED' AND a.source_id = i.id AND a.version = ?){i_job}"
    )
}

/// Binds everything `eligible_sql` asks for, in its order.
fn bind_eligible<'q>(
    mut query: sqlx::query::Query<'q, sqlx::MySql, sqlx::mysql::MySqlArguments>,
    q: &Discovery,
    person: Option<&'q str>,
    unqueued: bool,
) -> sqlx::query::Query<'q, sqlx::MySql, sqlx::mysql::MySqlArguments> {
    let window = q.now - chrono::Duration::days(q.window_days);
    let idle = q.now - chrono::Duration::minutes(q.idle_minutes);
    query = query.bind(q.min_plies).bind(window).bind(q.now);
    if let Some(p) = person {
        query = query.bind(p).bind(p);
    }
    query = query.bind(q.version);
    if unqueued {
        let (prefix, suffix) = key_parts("MATCH", q.version);
        query = query.bind(prefix).bind(suffix);
    }
    query = query.bind(q.min_plies).bind(window).bind(idle);
    if let Some(p) = person {
        query = query.bind(p);
    }
    query = query.bind(q.version);
    if unqueued {
        let (prefix, suffix) = key_parts("GAME", q.version);
        query = query.bind(prefix).bind(suffix);
    }
    let import_window = q.now - chrono::Duration::days(q.import_window_days);
    query = query.bind(q.min_plies).bind(import_window).bind(q.now);
    if let Some(p) = person {
        query = query.bind(p);
    }
    query = query.bind(q.version);
    if unqueued {
        let (prefix, suffix) = key_parts("IMPORTED", q.version);
        query = query.bind(prefix).bind(suffix);
    }
    query
}

impl MySqlStore {
    /// Plans from their rows, with their items.
    async fn plans_from(&self, rows: Vec<MySqlRow>) -> StoreResult<Vec<Plan>> {
        let mut out = Vec::with_capacity(rows.len());
        for r in &rows {
            let one = || -> Result<Plan, sqlx::Error> {
                let focus: Json<Vec<Focus>> = r.try_get("focus")?;
                let notes: Json<Vec<String>> = r.try_get("notes")?;
                Ok(Plan {
                    id: r.try_get("id")?,
                    subject: r.try_get("subject")?,
                    week_start: r.try_get("week_start")?,
                    created_at: r.try_get("created_at")?,
                    generator: r.try_get("generator")?,
                    focus: focus.0,
                    notes: notes.0,
                    items: vec![],
                })
            };
            let mut plan = one().map_err(db)?;
            let items =
                sqlx::query("SELECT * FROM coach_plan_item WHERE plan_id = ? ORDER BY position")
                    .bind(&plan.id)
                    .fetch_all(&self.pool)
                    .await
                    .map_err(db)?;
            for i in &items {
                let kind: u8 = i.try_get("kind").map_err(db)?;
                let Some(kind) = Kind::from_code(kind) else {
                    continue;
                };
                let focus: u8 = i.try_get("focus_index").map_err(db)?;
                let target: u16 = i.try_get("target").map_err(db)?;
                let position: u8 = i.try_get("position").map_err(db)?;
                plan.items.push(Item {
                    id: i.try_get("id").map_err(db)?,
                    focus: usize::from(focus),
                    position: u32::from(position),
                    kind,
                    target: u32::from(target),
                    done_at: i.try_get("done_at").map_err(db)?,
                    skipped_at: i.try_get("skipped_at").map_err(db)?,
                });
            }
            out.push(plan);
        }
        Ok(out)
    }

    /// Whether an imported game is still kept. A worker that finishes a game its owner has just deleted must not bring it back.
    async fn import_exists(&self, id: &str) -> StoreResult<bool> {
        Ok(sqlx::query("SELECT 1 FROM coach_import WHERE id = ?")
            .bind(id)
            .fetch_optional(&self.pool)
            .await
            .map_err(db)?
            .is_some())
    }
}

#[async_trait]
impl CoachStore for MySqlStore {
    async fn discover(&self, q: &Discovery, limit: u32) -> StoreResult<Vec<GameRef>> {
        let sql = format!(
            "{} ORDER BY finished_at DESC, id LIMIT ?",
            eligible_sql(false, true)
        );
        let rows = bind_eligible(sqlx::query(&sql), q, None, true)
            .bind(limit)
            .fetch_all(&self.pool)
            .await
            .map_err(db)?;
        rows.iter()
            .map(|r| {
                Ok(GameRef {
                    kind: r.try_get("kind")?,
                    id: r.try_get("id")?,
                    finished_at: r.try_get("finished_at")?,
                })
            })
            .collect::<Result<_, sqlx::Error>>()
            .map_err(db)
    }

    async fn count_waiting(&self, q: &Discovery, subject: &str) -> StoreResult<u32> {
        let sql = format!(
            "SELECT COUNT(*) AS n FROM ({}) AS waiting",
            eligible_sql(true, false)
        );
        let row = bind_eligible(sqlx::query(&sql), q, Some(subject), false)
            .fetch_one(&self.pool)
            .await
            .map_err(db)?;
        let n: i64 = row.try_get("n").map_err(db)?;
        Ok(n as u32)
    }

    async fn load_source(&self, kind: &str, id: &str) -> StoreResult<Option<GameSource>> {
        match kind {
            "MATCH" => {
                let Some(row) = sqlx::query("SELECT * FROM matches WHERE id = ?")
                    .bind(id)
                    .fetch_optional(&self.pool)
                    .await
                    .map_err(db)?
                else {
                    return Ok(None);
                };
                let one = |r: &MySqlRow| -> Result<GameSource, sqlx::Error> {
                    let finished: Option<NaiveDateTime> = r.try_get("finished_at")?;
                    Ok(GameSource {
                        kind: "MATCH".into(),
                        id: r.try_get("id")?,
                        start_fen: r.try_get("start_fen")?,
                        moves: moves_of(r.try_get("moves")?),
                        white: r.try_get("white_subject")?,
                        black: r.try_get("black_subject")?,
                        played_at: finished.unwrap_or(r.try_get("updated_at")?),
                        opponent: Opponent::Human,
                        result: result_of(r)?,
                    })
                };
                Ok(Some(one(&row).map_err(db)?))
            }
            "GAME" => {
                let Some(row) = sqlx::query("SELECT * FROM games WHERE id = ?")
                    .bind(id)
                    .fetch_optional(&self.pool)
                    .await
                    .map_err(db)?
                else {
                    return Ok(None);
                };
                let one = |r: &MySqlRow| -> Result<GameSource, sqlx::Error> {
                    let owner: Option<String> = r.try_get("owner")?;
                    let color: String = r.try_get("human_color")?;
                    let (white, black) = if color == "WHITE" {
                        (owner, None)
                    } else {
                        (None, owner)
                    };
                    Ok(GameSource {
                        kind: "GAME".into(),
                        id: r.try_get("id")?,
                        start_fen: r.try_get("start_fen")?,
                        moves: moves_of(r.try_get("moves")?),
                        white,
                        black,
                        played_at: r.try_get("updated_at")?,
                        opponent: Opponent::from_skill(r.try_get("skill_level")?),
                        result: result_of(r)?,
                    })
                };
                Ok(Some(one(&row).map_err(db)?))
            }
            "IMPORTED" => {
                let Some(row) = sqlx::query("SELECT * FROM coach_import WHERE id = ?")
                    .bind(id)
                    .fetch_optional(&self.pool)
                    .await
                    .map_err(db)?
                else {
                    return Ok(None);
                };
                let one = |r: &MySqlRow| -> Result<GameSource, sqlx::Error> {
                    let subject: String = r.try_get("subject")?;
                    let white: bool = r.try_get("white")?;
                    let moves: Json<Vec<String>> = r.try_get("moves")?;
                    let result: String = r.try_get("result")?;
                    Ok(GameSource {
                        kind: "IMPORTED".into(),
                        id: r.try_get("id")?,
                        start_fen: r.try_get("start_fen")?,
                        moves: moves
                            .0
                            .into_iter()
                            .map(|uci| SourceMove {
                                uci,
                                think_ms: None,
                            })
                            .collect(),
                        white: white.then(|| subject.clone()),
                        black: (!white).then_some(subject),
                        played_at: r.try_get("played_at")?,
                        opponent: Opponent::Imported,
                        result: outcome_of(&result),
                    })
                };
                Ok(Some(one(&row).map_err(db)?))
            }
            _ => Ok(None),
        }
    }

    async fn save_import(&self, g: &ImportedGame, max_total: u32) -> StoreResult<ImportSaved> {
        let have: i64 = sqlx::query("SELECT COUNT(*) AS n FROM coach_import WHERE subject = ?")
            .bind(&g.subject)
            .fetch_one(&self.pool)
            .await
            .map_err(db)?
            .try_get("n")
            .map_err(db)?;
        let dup = sqlx::query("SELECT 1 FROM coach_import WHERE subject = ? AND fingerprint = ?")
            .bind(&g.subject)
            .bind(&g.fingerprint)
            .fetch_optional(&self.pool)
            .await
            .map_err(db)?;
        if dup.is_some() {
            return Ok(ImportSaved::Duplicate);
        }
        if have >= i64::from(max_total) {
            return Ok(ImportSaved::QuotaFull);
        }
        let pk = self.next_id(Some(&g.subject)).await.map_err(keys)?;
        let done = sqlx::query(
            "INSERT IGNORE INTO coach_import (pk, id, subject, white, white_name, black_name, start_fen, moves, result, played_at, \
               imported_at, fingerprint) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(pk)
        .bind(&g.id)
        .bind(&g.subject)
        .bind(g.white)
        .bind(&g.white_name)
        .bind(&g.black_name)
        .bind(&g.start_fen)
        .bind(Json(&g.moves))
        .bind(crate::store::convert::outcome_name(g.result))
        .bind(g.played_at)
        .bind(g.imported_at)
        .bind(&g.fingerprint)
        .execute(&self.pool)
        .await
        .map_err(db)?;
        // Two requests with the same game at once: the unique key lets one in.
        Ok(if done.rows_affected() == 0 {
            ImportSaved::Duplicate
        } else {
            ImportSaved::Saved
        })
    }

    async fn list_imports(
        &self,
        subject: &str,
        version: u32,
        limit: u32,
    ) -> StoreResult<Vec<ImportInfo>> {
        let rows = sqlx::query(
            "SELECT i.id, i.white, i.white_name, i.black_name, i.result, i.played_at, i.imported_at, JSON_LENGTH(i.moves) AS plies, \
                    a.status, a.reason \
             FROM coach_import i \
             LEFT JOIN coach_analysis a ON a.source_kind = 'IMPORTED' AND a.source_id = i.id AND a.version = ? \
             WHERE i.subject = ? ORDER BY i.played_at DESC, i.id LIMIT ?",
        )
        .bind(version)
        .bind(subject)
        .bind(limit)
        .fetch_all(&self.pool)
        .await
        .map_err(db)?;
        rows.iter()
            .map(|r| {
                let status: Option<String> = r.try_get("status")?;
                let result: String = r.try_get("result")?;
                Ok(ImportInfo {
                    id: r.try_get("id")?,
                    played_at: r.try_get("played_at")?,
                    imported_at: r.try_get("imported_at")?,
                    white_name: r.try_get("white_name")?,
                    black_name: r.try_get("black_name")?,
                    white: r.try_get("white")?,
                    result: outcome_of(&result).unwrap_or(chess_core::Outcome::Draw),
                    plies: u32::try_from(r.try_get::<i64, _>("plies")?).unwrap_or(0),
                    status: match status.as_deref() {
                        Some(DONE) => "ANALYSED".into(),
                        Some(SKIPPED) => "SKIPPED".into(),
                        _ => "WAITING".into(),
                    },
                    reason: r.try_get("reason")?,
                })
            })
            .collect::<Result<_, sqlx::Error>>()
            .map_err(db)
    }

    async fn save_plan(&self, plan: &Plan) -> StoreResult<bool> {
        let mut pks = self
            .ids(Some(&plan.subject), 1 + plan.items.len() as u64)
            .await
            .map_err(keys)?;
        let pk = pks.next();
        let mut tx = self.pool.begin().await.map_err(db)?;
        let made = sqlx::query(
            "INSERT IGNORE INTO coach_plan (pk, id, subject, week_start, created_at, generator, focus, notes) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(pk)
        .bind(&plan.id)
        .bind(&plan.subject)
        .bind(plan.week_start)
        .bind(plan.created_at)
        .bind(&plan.generator)
        .bind(Json(&plan.focus))
        .bind(Json(&plan.notes))
        .execute(&mut *tx)
        .await
        .map_err(db)?
        .rows_affected();
        if made == 0 {
            return Ok(false);
        }
        for (i, pk) in plan.items.iter().zip(pks) {
            sqlx::query(
                "INSERT INTO coach_plan_item (pk, id, plan_id, position, focus_index, kind, target, done_at, skipped_at) \
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
            )
            .bind(pk)
            .bind(&i.id)
            .bind(&plan.id)
            .bind(i.position)
            .bind(i.focus as u32)
            .bind(i.kind.code())
            .bind(i.target)
            .bind(i.done_at)
            .bind(i.skipped_at)
            .execute(&mut *tx)
            .await
            .map_err(db)?;
        }
        tx.commit().await.map_err(db)?;
        Ok(true)
    }

    async fn plan_of(&self, subject: &str, week: NaiveDate) -> StoreResult<Option<Plan>> {
        let rows = sqlx::query("SELECT * FROM coach_plan WHERE subject = ? AND week_start = ?")
            .bind(subject)
            .bind(week)
            .fetch_all(&self.pool)
            .await
            .map_err(db)?;
        Ok(self.plans_from(rows).await?.into_iter().next())
    }

    async fn plans_before(
        &self,
        subject: &str,
        week: NaiveDate,
        limit: u32,
    ) -> StoreResult<Vec<Plan>> {
        let rows = sqlx::query(
            "SELECT * FROM coach_plan WHERE subject = ? AND week_start < ? ORDER BY week_start DESC LIMIT ?",
        )
        .bind(subject)
        .bind(week)
        .bind(limit)
        .fetch_all(&self.pool)
        .await
        .map_err(db)?;
        self.plans_from(rows).await
    }

    async fn item_kind(&self, subject: &str, item_id: &str) -> StoreResult<Option<Kind>> {
        let row = sqlx::query(
            "SELECT i.kind FROM coach_plan_item i JOIN coach_plan p ON p.id = i.plan_id WHERE i.id = ? AND p.subject = ?",
        )
        .bind(item_id)
        .bind(subject)
        .fetch_optional(&self.pool)
        .await
        .map_err(db)?;
        let Some(row) = row else { return Ok(None) };
        let code: u8 = row.try_get("kind").map_err(db)?;
        Ok(Kind::from_code(code))
    }

    async fn mark_item(
        &self,
        subject: &str,
        item_id: &str,
        mark: Mark,
        now: NaiveDateTime,
    ) -> StoreResult<bool> {
        let set = match mark {
            Mark::Done => "i.done_at = COALESCE(i.done_at, ?), i.skipped_at = NULL",
            Mark::Skip => "i.skipped_at = COALESCE(i.skipped_at, ?), i.done_at = NULL",
        };
        let sql = format!(
            "UPDATE coach_plan_item i JOIN coach_plan p ON p.id = i.plan_id SET {set} WHERE i.id = ? AND p.subject = ?"
        );
        // MySQL counts a row as affected only if it changed, so look first whether the item is the person's.
        let mine = sqlx::query(
            "SELECT 1 FROM coach_plan_item i JOIN coach_plan p ON p.id = i.plan_id WHERE i.id = ? AND p.subject = ?",
        )
        .bind(item_id)
        .bind(subject)
        .fetch_optional(&self.pool)
        .await
        .map_err(db)?;
        if mine.is_none() {
            return Ok(false);
        }
        sqlx::query(&sql)
            .bind(now)
            .bind(item_id)
            .bind(subject)
            .execute(&self.pool)
            .await
            .map_err(db)?;
        Ok(true)
    }

    async fn delete_import(&self, subject: &str, id: &str) -> StoreResult<bool> {
        let mut tx = self.pool.begin().await.map_err(db)?;
        let mine =
            sqlx::query("SELECT 1 FROM coach_import WHERE id = ? AND subject = ? FOR UPDATE")
                .bind(id)
                .bind(subject)
                .fetch_optional(&mut *tx)
                .await
                .map_err(db)?;
        if mine.is_none() {
            return Ok(false);
        }
        sqlx::query(
            "DELETE t FROM coach_finding_tag t JOIN coach_finding f ON f.id = t.finding_id \
             WHERE f.source_kind = 'IMPORTED' AND f.source_id = ?",
        )
        .bind(id)
        .execute(&mut *tx)
        .await
        .map_err(db)?;
        for table in [
            "coach_finding",
            "coach_counter",
            "coach_game_style",
            "coach_classification",
            "coach_analysis",
            "coach_job",
        ] {
            sqlx::query(&format!(
                "DELETE FROM {table} WHERE source_kind = 'IMPORTED' AND source_id = ?"
            ))
            .bind(id)
            .execute(&mut *tx)
            .await
            .map_err(db)?;
        }
        sqlx::query("DELETE FROM coach_import WHERE id = ? AND subject = ?")
            .bind(id)
            .bind(subject)
            .execute(&mut *tx)
            .await
            .map_err(db)?;
        tx.commit().await.map_err(db)?;
        Ok(true)
    }

    async fn enqueue(&self, job: &NewJob) -> StoreResult<bool> {
        let id = self.next_id(None).await.map_err(keys)?;
        let done = sqlx::query(
            "INSERT IGNORE INTO coach_job (id, kind, dedupe_key, source_kind, source_id, priority, status, attempts, run_after, created_at, updated_at) \
             VALUES (?, ?, ?, ?, ?, ?, 'PENDING', 0, ?, ?, ?)",
        )
        .bind(id)
        .bind(&job.kind)
        .bind(&job.dedupe_key)
        .bind(&job.source_kind)
        .bind(&job.source_id)
        .bind(job.priority)
        .bind(job.run_after)
        .bind(job.now)
        .bind(job.now)
        .execute(&self.pool)
        .await
        .map_err(db)?;
        Ok(done.rows_affected() > 0)
    }

    async fn claim_job(
        &self,
        worker: &str,
        now: NaiveDateTime,
        lease_seconds: i64,
    ) -> StoreResult<Option<Job>> {
        let mut tx = self.pool.begin().await.map_err(db)?;
        // Another worker's locked row is skipped, not waited for: two workers never take the same job.
        let Some(found) = sqlx::query(
            "SELECT id FROM coach_job \
             WHERE (status IN ('PENDING', 'RETRY') AND run_after <= ?) OR (status = 'RUNNING' AND lease_until < ?) \
             ORDER BY priority, run_after, id LIMIT 1 FOR UPDATE SKIP LOCKED",
        )
        .bind(now)
        .bind(now)
        .fetch_optional(&mut *tx)
        .await
        .map_err(db)?
        else {
            tx.rollback().await.map_err(db)?;
            return Ok(None);
        };
        let id: u64 = found.try_get("id").map_err(db)?;
        sqlx::query(
            "UPDATE coach_job SET status = 'RUNNING', attempts = attempts + 1, locked_by = ?, lease_until = ?, updated_at = ? WHERE id = ?",
        )
        .bind(worker)
        .bind(now + chrono::Duration::seconds(lease_seconds))
        .bind(now)
        .bind(id)
        .execute(&mut *tx)
        .await
        .map_err(db)?;
        let row = sqlx::query("SELECT * FROM coach_job WHERE id = ?")
            .bind(id)
            .fetch_one(&mut *tx)
            .await
            .map_err(db)?;
        tx.commit().await.map_err(db)?;
        Ok(Some(job_row(&row).map_err(db)?))
    }

    async fn checkpoint_job(
        &self,
        id: u64,
        worker: &str,
        checkpoint: &str,
        now: NaiveDateTime,
        lease_seconds: i64,
    ) -> StoreResult<bool> {
        let done = sqlx::query(
            "UPDATE coach_job SET checkpoint = ?, lease_until = ?, updated_at = ? WHERE id = ? AND locked_by = ? AND status = 'RUNNING'",
        )
        .bind(checkpoint)
        .bind(now + chrono::Duration::seconds(lease_seconds))
        .bind(now)
        .bind(id)
        .bind(worker)
        .execute(&self.pool)
        .await
        .map_err(db)?;
        Ok(done.rows_affected() > 0)
    }

    async fn finish_job(&self, id: u64, worker: &str, now: NaiveDateTime) -> StoreResult<()> {
        sqlx::query(
            "UPDATE coach_job SET status = 'DONE', checkpoint = NULL, lease_until = NULL, updated_at = ? \
             WHERE id = ? AND locked_by = ? AND status = 'RUNNING'",
        )
        .bind(now)
        .bind(id)
        .bind(worker)
        .execute(&self.pool)
        .await
        .map_err(db)?;
        Ok(())
    }

    async fn retry_job(
        &self,
        id: u64,
        worker: &str,
        run_after: NaiveDateTime,
        error: &str,
        now: NaiveDateTime,
        forgive: bool,
    ) -> StoreResult<()> {
        sqlx::query(
            "UPDATE coach_job SET status = 'RETRY', run_after = ?, lease_until = NULL, last_error = ?, updated_at = ?, \
                    attempts = IF(?, GREATEST(attempts, 1) - 1, attempts) \
             WHERE id = ? AND locked_by = ? AND status = 'RUNNING'",
        )
        .bind(run_after)
        .bind(error.chars().take(255).collect::<String>())
        .bind(now)
        .bind(forgive)
        .bind(id)
        .bind(worker)
        .execute(&self.pool)
        .await
        .map_err(db)?;
        Ok(())
    }

    async fn kill_job(
        &self,
        id: u64,
        worker: &str,
        error: &str,
        now: NaiveDateTime,
    ) -> StoreResult<()> {
        sqlx::query(
            "UPDATE coach_job SET status = 'DEAD', lease_until = NULL, last_error = ?, updated_at = ? \
             WHERE id = ? AND locked_by = ? AND status = 'RUNNING'",
        )
        .bind(error.chars().take(255).collect::<String>())
        .bind(now)
        .bind(id)
        .bind(worker)
        .execute(&self.pool)
        .await
        .map_err(db)?;
        Ok(())
    }

    async fn save_analysis(&self, r: &AnalysisRecord) -> StoreResult<()> {
        if r.source_kind == "IMPORTED" && !self.import_exists(&r.source_id).await? {
            return Ok(());
        }
        let evals = (!r.evals.is_empty()).then_some(Json(&r.evals));
        let summary = r.summary.as_ref().map(Json);
        let pk = self.next_id(None).await.map_err(keys)?;
        sqlx::query(
            "INSERT INTO coach_analysis (pk, source_kind, source_id, version, status, reason, depth, engine, plies, white_subject, black_subject, played_at, evals, summary, analysed_at) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?) \
             ON DUPLICATE KEY UPDATE status = VALUES(status), reason = VALUES(reason), depth = VALUES(depth), engine = VALUES(engine), \
               plies = VALUES(plies), white_subject = VALUES(white_subject), black_subject = VALUES(black_subject), \
               played_at = VALUES(played_at), evals = VALUES(evals), summary = VALUES(summary), analysed_at = VALUES(analysed_at)",
        )
        .bind(pk)
        .bind(&r.source_kind)
        .bind(&r.source_id)
        .bind(r.version)
        .bind(&r.status)
        .bind(r.reason.as_ref().map(|s| s.chars().take(255).collect::<String>()))
        .bind(r.depth)
        .bind(&r.engine)
        .bind(r.plies)
        .bind(&r.white)
        .bind(&r.black)
        .bind(r.played_at)
        .bind(evals)
        .bind(summary)
        .bind(r.analysed_at)
        .execute(&self.pool)
        .await
        .map_err(db)?;
        Ok(())
    }

    async fn save_classification(&self, c: &Classification) -> StoreResult<()> {
        if c.source_kind == "IMPORTED" && !self.import_exists(&c.source_id).await? {
            return Ok(());
        }
        // Numbers first, so no transaction waits for a second connection (or holds a person's row while it writes).
        let classification_pk = self.next_id(None).await.map_err(keys)?;
        let mut counter_pks = Vec::with_capacity(c.counters.len());
        for k in &c.counters {
            counter_pks.push(self.next_id(Some(&k.subject)).await.map_err(keys)?);
        }
        let mut style_pks = Vec::with_capacity(c.styles.len());
        for g in &c.styles {
            style_pks.push(self.next_id(Some(&g.subject)).await.map_err(keys)?);
        }
        // One number for each finding and then one for each of its tags.
        let mut finding_pks = Vec::with_capacity(c.findings.len());
        for f in &c.findings {
            let n = 1 + f.tags.len() as u64;
            finding_pks.push(self.ids(Some(&f.subject), n).await.map_err(keys)?);
        }
        let mut tx = self.pool.begin().await.map_err(db)?;
        // Replace what was there: the old findings (and their tags) go, the new ones come.
        sqlx::query(
            "DELETE t FROM coach_finding_tag t JOIN coach_finding f ON f.id = t.finding_id \
             WHERE f.source_kind = ? AND f.source_id = ? AND f.version = ?",
        )
        .bind(&c.source_kind)
        .bind(&c.source_id)
        .bind(c.version)
        .execute(&mut *tx)
        .await
        .map_err(db)?;
        sqlx::query(
            "DELETE FROM coach_counter WHERE source_kind = ? AND source_id = ? AND version = ?",
        )
        .bind(&c.source_kind)
        .bind(&c.source_id)
        .bind(c.version)
        .execute(&mut *tx)
        .await
        .map_err(db)?;
        for (k, pk) in c.counters.iter().zip(counter_pks) {
            sqlx::query(
                "INSERT INTO coach_counter (pk, source_kind, source_id, version, subject, category, opponent, phase, \
                   opportunities, failures, loss_sum, played_on) \
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            )
            .bind(pk)
            .bind(&c.source_kind)
            .bind(&c.source_id)
            .bind(c.version)
            .bind(&k.subject)
            .bind(k.category.code())
            .bind(k.opponent.code())
            .bind(k.phase.code())
            .bind(k.opportunities)
            .bind(k.failures)
            .bind(k.loss_sum)
            .bind(c.played_at)
            .execute(&mut *tx)
            .await
            .map_err(db)?;
        }
        sqlx::query(
            "DELETE FROM coach_game_style WHERE source_kind = ? AND source_id = ? AND version = ?",
        )
        .bind(&c.source_kind)
        .bind(&c.source_id)
        .bind(c.version)
        .execute(&mut *tx)
        .await
        .map_err(db)?;
        for (g, pk) in c.styles.iter().zip(style_pks) {
            sqlx::query(
                "INSERT INTO coach_game_style (pk, source_kind, source_id, version, subject, white, opponent, played_on, result, moves, \
                   accuracy, avg_think_ms, best_eval, worst_eval, captures, queens_off_ply, castled_on_move, sharp_moves, \
                   sharp_failures, quiet_moves, quiet_failures, first_san, vs_san) \
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            )
            .bind(pk)
            .bind(&c.source_kind)
            .bind(&c.source_id)
            .bind(c.version)
            .bind(&g.subject)
            .bind(g.white)
            .bind(g.opponent.code())
            .bind(g.played_on)
            .bind(g.result.map(|r| r.code()))
            .bind(g.moves)
            .bind(g.accuracy)
            .bind(g.avg_think_ms)
            .bind(g.best_eval)
            .bind(g.worst_eval)
            .bind(g.captures)
            .bind(g.queens_off_ply)
            .bind(g.castled_on_move)
            .bind(g.sharp_moves)
            .bind(g.sharp_failures)
            .bind(g.quiet_moves)
            .bind(g.quiet_failures)
            .bind(&g.first_san)
            .bind(&g.vs_san)
            .execute(&mut *tx)
            .await
            .map_err(db)?;
        }
        sqlx::query(
            "DELETE FROM coach_finding WHERE source_kind = ? AND source_id = ? AND version = ?",
        )
        .bind(&c.source_kind)
        .bind(&c.source_id)
        .bind(c.version)
        .execute(&mut *tx)
        .await
        .map_err(db)?;
        for (f, mut pks) in c.findings.iter().zip(finding_pks) {
            let id = pks.start;
            pks.start += 1;
            sqlx::query(
                "INSERT INTO coach_finding (id, source_kind, source_id, version, ply, subject, side, uci, san, best_uci, best_san, \
                   phase, grade, cp_loss, win_loss, eval_before, eval_after, played_at) \
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            )
            .bind(id)
            .bind(&c.source_kind)
            .bind(&c.source_id)
            .bind(c.version)
            .bind(f.ply)
            .bind(&f.subject)
            .bind(&f.side)
            .bind(&f.uci)
            .bind(&f.san)
            .bind(&f.best_uci)
            .bind(&f.best_san)
            .bind(&f.phase)
            .bind(&f.grade)
            .bind(f.cp_loss)
            .bind(f.win_loss)
            .bind(f.eval_before)
            .bind(f.eval_after)
            .bind(c.played_at)
            .execute(&mut *tx)
            .await
            .map_err(db)?;
            for (t, pk) in f.tags.iter().zip(pks) {
                sqlx::query(
                    "INSERT INTO coach_finding_tag (pk, finding_id, motif, role, score, shown_by, squares, basis) \
                     VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
                )
                .bind(pk)
                .bind(id)
                .bind(t.motif.code())
                .bind(t.role.code())
                .bind(t.score)
                .bind(&t.shown_by)
                .bind(Json(&t.squares))
                .bind(Json(&t.basis))
                .execute(&mut *tx)
                .await
                .map_err(db)?;
            }
        }
        sqlx::query(
            "INSERT INTO coach_classification (pk, source_kind, source_id, version, classifier, played_at, classified_at, features, opponent) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?) \
             ON DUPLICATE KEY UPDATE classifier = VALUES(classifier), played_at = VALUES(played_at), \
               classified_at = VALUES(classified_at), features = VALUES(features), opponent = VALUES(opponent)",
        )
        .bind(classification_pk)
        .bind(&c.source_kind)
        .bind(&c.source_id)
        .bind(c.version)
        .bind(c.classifier)
        .bind(c.played_at)
        .bind(c.classified_at)
        .bind(c.features.as_ref().map(Json))
        .bind(c.opponent.code())
        .execute(&mut *tx)
        .await
        .map_err(db)?;
        tx.commit().await.map_err(db)
    }

    async fn load_classification(
        &self,
        kind: &str,
        id: &str,
        version: u32,
    ) -> StoreResult<Option<Classification>> {
        let Some(head) = sqlx::query(
            "SELECT classifier, played_at, classified_at, features, opponent FROM coach_classification \
             WHERE source_kind = ? AND source_id = ? AND version = ?",
        )
        .bind(kind)
        .bind(id)
        .bind(version)
        .fetch_optional(&self.pool)
        .await
        .map_err(db)?
        else {
            return Ok(None);
        };
        let features: Option<Json<coach::GameFeatures>> = head.try_get("features").map_err(db)?;
        let rows = sqlx::query(
            "SELECT f.id, f.ply, f.subject, f.side, f.uci, f.san, f.best_uci, f.best_san, f.phase, f.grade, f.cp_loss, \
                    f.win_loss, f.eval_before, f.eval_after \
             FROM coach_finding f WHERE f.source_kind = ? AND f.source_id = ? AND f.version = ? ORDER BY f.ply",
        )
        .bind(kind)
        .bind(id)
        .bind(version)
        .fetch_all(&self.pool)
        .await
        .map_err(db)?;
        let tag_rows = sqlx::query(
            "SELECT t.finding_id, t.motif, t.role, t.score, t.shown_by, t.squares, t.basis \
             FROM coach_finding_tag t JOIN coach_finding f ON f.id = t.finding_id \
             WHERE f.source_kind = ? AND f.source_id = ? AND f.version = ? ORDER BY t.score DESC, t.motif, t.role",
        )
        .bind(kind)
        .bind(id)
        .bind(version)
        .fetch_all(&self.pool)
        .await
        .map_err(db)?;
        let mut findings = Vec::with_capacity(rows.len());
        for r in &rows {
            let fid: u64 = r.try_get("id").map_err(db)?;
            let mut tags = Vec::new();
            for t in tag_rows
                .iter()
                .filter(|t| t.try_get::<u64, _>("finding_id").is_ok_and(|x| x == fid))
            {
                let motif: u16 = t.try_get("motif").map_err(db)?;
                let role: u8 = t.try_get("role").map_err(db)?;
                let (Some(motif), Some(role)) = (
                    coach::motifs::Motif::from_code(motif),
                    coach::Role::from_code(role),
                ) else {
                    return Err(StoreError::Corrupt(format!(
                        "tag {motif}/{role} of finding {fid} is not known"
                    )));
                };
                let squares: Json<Vec<String>> = t.try_get("squares").map_err(db)?;
                let basis: Json<Vec<String>> = t.try_get("basis").map_err(db)?;
                tags.push(coach::Tag {
                    motif,
                    role,
                    score: t.try_get("score").map_err(db)?,
                    shown_by: t.try_get("shown_by").map_err(db)?,
                    squares: squares.0,
                    basis: basis.0,
                });
            }
            findings.push(coach::Finding {
                ply: r.try_get::<u16, _>("ply").map_err(db)?.into(),
                subject: r.try_get("subject").map_err(db)?,
                side: r.try_get("side").map_err(db)?,
                uci: r.try_get("uci").map_err(db)?,
                san: r.try_get("san").map_err(db)?,
                best_uci: r.try_get("best_uci").map_err(db)?,
                best_san: r.try_get("best_san").map_err(db)?,
                phase: r.try_get("phase").map_err(db)?,
                grade: r.try_get("grade").map_err(db)?,
                cp_loss: r.try_get("cp_loss").map_err(db)?,
                win_loss: r.try_get("win_loss").map_err(db)?,
                eval_before: r.try_get("eval_before").map_err(db)?,
                eval_after: r.try_get("eval_after").map_err(db)?,
                tags,
            });
        }
        let counter_rows = sqlx::query(
            "SELECT subject, category, opponent, phase, opportunities, failures, loss_sum FROM coach_counter \
             WHERE source_kind = ? AND source_id = ? AND version = ? ORDER BY subject, category, opponent, phase",
        )
        .bind(kind)
        .bind(id)
        .bind(version)
        .fetch_all(&self.pool)
        .await
        .map_err(db)?;
        let mut counters = Vec::with_capacity(counter_rows.len());
        for r in &counter_rows {
            let (category, opponent, phase): (u16, u8, u8) = (
                r.try_get("category").map_err(db)?,
                r.try_get("opponent").map_err(db)?,
                r.try_get("phase").map_err(db)?,
            );
            let (Some(category), Some(opponent), Some(phase)) = (
                coach::counters::Category::from_code(category),
                Opponent::from_code(opponent),
                coach::summary::Phase::from_code(phase),
            ) else {
                return Err(StoreError::Corrupt(format!(
                    "counter {category}/{opponent}/{phase} of {kind} {id} is not known"
                )));
            };
            counters.push(coach::counters::Counter {
                subject: r.try_get("subject").map_err(db)?,
                category,
                opponent,
                phase,
                opportunities: r.try_get("opportunities").map_err(db)?,
                failures: r.try_get("failures").map_err(db)?,
                loss_sum: r.try_get("loss_sum").map_err(db)?,
            });
        }
        let style_rows = sqlx::query(&format!("{STYLE_COLUMNS} WHERE source_kind = ? AND source_id = ? AND version = ? ORDER BY subject"))
            .bind(kind)
            .bind(id)
            .bind(version)
            .fetch_all(&self.pool)
            .await
            .map_err(db)?;
        let styles = style_rows
            .iter()
            .map(style_row)
            .collect::<Result<Vec<_>, _>>()?;
        let opponent: u8 = head.try_get("opponent").map_err(db)?;
        Ok(Some(Classification {
            source_kind: kind.to_string(),
            source_id: id.to_string(),
            version,
            classifier: head.try_get::<u16, _>("classifier").map_err(db)?.into(),
            played_at: head.try_get("played_at").map_err(db)?,
            classified_at: head.try_get("classified_at").map_err(db)?,
            features: features.map(|j| j.0),
            opponent: Opponent::from_code(opponent).ok_or_else(|| {
                StoreError::Corrupt(format!("opponent {opponent} of {kind} {id} is not known"))
            })?,
            findings,
            counters,
            styles,
        }))
    }

    async fn styles_of(
        &self,
        subject: &str,
        version: u32,
        since: NaiveDateTime,
    ) -> StoreResult<Vec<coach::style::GameStyle>> {
        let rows = sqlx::query(&format!(
            "{STYLE_COLUMNS} WHERE subject = ? AND version = ? AND played_on >= ? ORDER BY played_on, source_id"
        ))
        .bind(subject)
        .bind(version)
        .bind(since)
        .fetch_all(&self.pool)
        .await
        .map_err(db)?;
        rows.iter().map(style_row).collect()
    }

    async fn counters_of(
        &self,
        subject: &str,
        version: u32,
        since: NaiveDateTime,
    ) -> StoreResult<Vec<CounterRow>> {
        let rows = sqlx::query(
            "SELECT source_kind, source_id, category, opponent, phase, opportunities, failures, loss_sum, played_on \
             FROM coach_counter WHERE subject = ? AND version = ? AND played_on >= ? \
             ORDER BY played_on, source_id, category, phase",
        )
        .bind(subject)
        .bind(version)
        .bind(since)
        .fetch_all(&self.pool)
        .await
        .map_err(db)?;
        rows.iter()
            .map(|r| {
                let (category, opponent, phase): (u16, u8, u8) = (
                    r.try_get("category").map_err(db)?,
                    r.try_get("opponent").map_err(db)?,
                    r.try_get("phase").map_err(db)?,
                );
                let (Some(category), Some(opponent), Some(phase)) = (
                    coach::counters::Category::from_code(category),
                    Opponent::from_code(opponent),
                    coach::summary::Phase::from_code(phase),
                ) else {
                    return Err(StoreError::Corrupt(format!(
                        "counter {category}/{opponent}/{phase} is not known"
                    )));
                };
                Ok(CounterRow {
                    source_kind: r.try_get("source_kind").map_err(db)?,
                    source_id: r.try_get("source_id").map_err(db)?,
                    played_on: r.try_get("played_on").map_err(db)?,
                    category,
                    opponent,
                    phase,
                    opportunities: r.try_get("opportunities").map_err(db)?,
                    failures: r.try_get("failures").map_err(db)?,
                    loss_sum: r.try_get("loss_sum").map_err(db)?,
                })
            })
            .collect()
    }

    async fn peer_totals(
        &self,
        exclude: &str,
        version: u32,
        since: NaiveDateTime,
        until: NaiveDateTime,
        min_opportunities: u32,
    ) -> StoreResult<Vec<PeerTotal>> {
        let rows = sqlx::query(
            "SELECT category, opponent, phase, COUNT(*) AS people, CAST(SUM(o) AS UNSIGNED) AS opportunities, CAST(SUM(f) AS UNSIGNED) AS failures FROM ( \
               SELECT subject, category, opponent, phase, SUM(opportunities) AS o, SUM(failures) AS f \
               FROM coach_counter WHERE subject <> ? AND version = ? AND played_on >= ? AND played_on <= ? \
               GROUP BY subject, category, opponent, phase HAVING SUM(opportunities) >= ? \
             ) per_person GROUP BY category, opponent, phase ORDER BY category, opponent, phase",
        )
        .bind(exclude)
        .bind(version)
        .bind(since)
        .bind(until)
        .bind(min_opportunities)
        .fetch_all(&self.pool)
        .await
        .map_err(db)?;
        rows.iter()
            .map(|r| {
                let (category, opponent, phase): (u16, u8, u8) = (
                    r.try_get("category").map_err(db)?,
                    r.try_get("opponent").map_err(db)?,
                    r.try_get("phase").map_err(db)?,
                );
                let (Some(category), Some(opponent), Some(phase)) = (
                    coach::counters::Category::from_code(category),
                    Opponent::from_code(opponent),
                    coach::summary::Phase::from_code(phase),
                ) else {
                    return Err(StoreError::Corrupt(format!(
                        "counter {category}/{opponent}/{phase} is not known"
                    )));
                };
                Ok(PeerTotal {
                    category,
                    opponent,
                    phase,
                    people: u32::try_from(r.try_get::<i64, _>("people").map_err(db)?).unwrap_or(0),
                    opportunities: r.try_get("opportunities").map_err(db)?,
                    failures: r.try_get("failures").map_err(db)?,
                })
            })
            .collect()
    }

    async fn examples(
        &self,
        subject: &str,
        category: coach::counters::Category,
        opponent: Opponent,
        version: u32,
        since: NaiveDateTime,
        limit: u32,
    ) -> StoreResult<Vec<Example>> {
        use coach::counters::Category;
        let (join, filter, bind): (&str, &str, Option<(u16, u8)>) = match category {
            Category::Accuracy => ("", "", None),
            Category::ConvertAdvantage => ("", "AND f.eval_before >= 300", None),
            Category::HoldDefence => ("", "AND f.eval_before <= -300", None),
            Category::Missed(m) => (
                "JOIN coach_finding_tag t ON t.finding_id = f.id",
                "AND t.motif = ? AND t.role = ?",
                Some((m.code(), coach::Role::Missed.code())),
            ),
            Category::Allowed(m) => (
                "JOIN coach_finding_tag t ON t.finding_id = f.id",
                "AND t.motif = ? AND t.role = ?",
                Some((m.code(), coach::Role::Allowed.code())),
            ),
        };
        let sql = format!(
            "SELECT f.source_kind, f.source_id, f.ply, f.san, f.best_san, f.grade, f.cp_loss, f.played_at \
             FROM coach_finding f \
             JOIN coach_classification c ON c.source_kind = f.source_kind AND c.source_id = f.source_id AND c.version = f.version \
             {join} \
             WHERE f.subject = ? AND f.version = ? AND f.played_at >= ? AND c.opponent = ? {filter} \
             ORDER BY f.cp_loss DESC, f.played_at DESC, f.source_id, f.ply LIMIT ?"
        );
        let mut q = sqlx::query(&sql)
            .bind(subject)
            .bind(version)
            .bind(since)
            .bind(opponent.code());
        if let Some((motif, role)) = bind {
            q = q.bind(motif).bind(role);
        }
        let rows = q.bind(limit).fetch_all(&self.pool).await.map_err(db)?;
        rows.iter()
            .map(|r| {
                Ok(Example {
                    source_kind: r.try_get("source_kind")?,
                    source_id: r.try_get("source_id")?,
                    ply: r.try_get::<u16, _>("ply")?.into(),
                    san: r.try_get("san")?,
                    best_san: r.try_get("best_san")?,
                    grade: r.try_get("grade")?,
                    cp_loss: r.try_get("cp_loss")?,
                    played_at: r.try_get("played_at")?,
                })
            })
            .collect::<Result<_, sqlx::Error>>()
            .map_err(db)
    }

    async fn unclassified(
        &self,
        version: u32,
        classifier: u32,
        limit: u32,
    ) -> StoreResult<Vec<(String, String)>> {
        let rows = sqlx::query(
            "SELECT a.source_kind, a.source_id FROM coach_analysis a \
             LEFT JOIN coach_classification c ON c.source_kind = a.source_kind AND c.source_id = a.source_id AND c.version = a.version \
             WHERE a.version = ? AND a.status = 'DONE' AND (c.classifier IS NULL OR c.classifier < ?) \
             ORDER BY a.analysed_at, a.source_id LIMIT ?",
        )
        .bind(version)
        .bind(classifier)
        .bind(limit)
        .fetch_all(&self.pool)
        .await
        .map_err(db)?;
        rows.iter()
            .map(|r| Ok((r.try_get("source_kind")?, r.try_get("source_id")?)))
            .collect::<Result<_, sqlx::Error>>()
            .map_err(db)
    }

    async fn lesson_games(
        &self,
        subject: &str,
        version: u32,
        limit: u32,
    ) -> StoreResult<Vec<LessonGame>> {
        // One row for each finding, and one with no finding for a game without any.
        let rows = sqlx::query(
            "SELECT g.*, f.ply, f.san, f.grade, f.win_loss, f.eval_before, f.eval_after FROM ( \
                 SELECT a.source_kind, a.source_id, a.played_at, c.opponent, \
                        a.white_subject <=> ? AS is_white, a.black_subject <=> ? AS is_black \
                 FROM coach_analysis a \
                 JOIN coach_classification c ON c.source_kind = a.source_kind AND c.source_id = a.source_id AND c.version = a.version \
                 WHERE a.version = ? AND a.status = ? AND (a.white_subject = ? OR a.black_subject = ?) \
                 ORDER BY a.played_at DESC, a.source_kind, a.source_id LIMIT ? \
             ) g \
             LEFT JOIN coach_finding f ON f.source_kind = g.source_kind AND f.source_id = g.source_id AND f.version = ? AND f.subject = ? \
             ORDER BY g.played_at DESC, g.source_kind, g.source_id, f.ply",
        )
        .bind(subject)
        .bind(subject)
        .bind(version)
        .bind(DONE)
        .bind(subject)
        .bind(subject)
        .bind(limit)
        .bind(version)
        .bind(subject)
        .fetch_all(&self.pool)
        .await
        .map_err(db)?;
        let mut games: Vec<LessonGame> = Vec::new();
        for r in &rows {
            let kind: String = r.try_get("source_kind").map_err(db)?;
            let id: String = r.try_get("source_id").map_err(db)?;
            if games.last().is_none_or(|g| g.kind != kind || g.id != id) {
                let code: u8 = r.try_get("opponent").map_err(db)?;
                let opponent = Opponent::from_code(code).ok_or_else(|| {
                    StoreError::Corrupt(format!("opponent {code} of game {id} is not known"))
                })?;
                games.push(LessonGame {
                    kind,
                    id,
                    played_at: r.try_get("played_at").map_err(db)?,
                    opponent,
                    white: r.try_get::<i64, _>("is_white").map_err(db)? != 0,
                    black: r.try_get::<i64, _>("is_black").map_err(db)? != 0,
                    moves: Vec::new(),
                });
            }
            let Some(ply) = r.try_get::<Option<u16>, _>("ply").map_err(db)? else {
                continue;
            };
            let game = games.last_mut().expect("pushed above");
            game.moves.push(LessonMove {
                san: r.try_get("san").map_err(db)?,
                grade: r.try_get("grade").map_err(db)?,
                swing: coach::lesson::Swing {
                    ply: ply.into(),
                    win_loss: r.try_get("win_loss").map_err(db)?,
                    eval_before: r.try_get("eval_before").map_err(db)?,
                    eval_after: r.try_get("eval_after").map_err(db)?,
                },
            });
        }
        Ok(games)
    }

    async fn load_analysis(
        &self,
        kind: &str,
        id: &str,
        version: u32,
    ) -> StoreResult<Option<AnalysisRecord>> {
        let Some(r) = sqlx::query(
            "SELECT * FROM coach_analysis WHERE source_kind = ? AND source_id = ? AND version = ?",
        )
        .bind(kind)
        .bind(id)
        .bind(version)
        .fetch_optional(&self.pool)
        .await
        .map_err(db)?
        else {
            return Ok(None);
        };
        let read = |r: &MySqlRow| -> Result<AnalysisRecord, sqlx::Error> {
            let evals: Option<Json<Vec<PlyEval>>> = r.try_get("evals")?;
            let summary: Option<Json<GameSummary>> = r.try_get("summary")?;
            Ok(AnalysisRecord {
                source_kind: r.try_get("source_kind")?,
                source_id: r.try_get("source_id")?,
                version: r.try_get::<u16, _>("version")?.into(),
                status: r.try_get("status")?,
                reason: r.try_get("reason")?,
                depth: r.try_get::<u16, _>("depth")?.into(),
                engine: r.try_get("engine")?,
                plies: r.try_get("plies")?,
                white: r.try_get("white_subject")?,
                black: r.try_get("black_subject")?,
                played_at: r.try_get("played_at")?,
                evals: evals.map(|j| j.0).unwrap_or_default(),
                summary: summary.map(|j| j.0),
                analysed_at: r.try_get("analysed_at")?,
            })
        };
        Ok(Some(read(&r).map_err(db)?))
    }

    async fn status_of(&self, q: &Discovery, subject: &str) -> StoreResult<CoachStatus> {
        let waiting = self.count_waiting(q, subject).await?;
        let row = sqlx::query(
            "SELECT CAST(COALESCE(SUM(status = 'DONE'), 0) AS SIGNED) AS done, CAST(COALESCE(SUM(status = 'SKIPPED'), 0) AS SIGNED) AS skipped, \
                    MAX(CASE WHEN status = 'DONE' THEN analysed_at END) AS last_at \
             FROM coach_analysis WHERE version = ? AND (white_subject = ? OR black_subject = ?)",
        )
        .bind(q.version)
        .bind(subject)
        .bind(subject)
        .fetch_one(&self.pool)
        .await
        .map_err(db)?;
        let done: i64 = row.try_get("done").map_err(db)?;
        let skipped: i64 = row.try_get("skipped").map_err(db)?;
        Ok(CoachStatus {
            analysed: done as u32,
            skipped: skipped as u32,
            waiting,
            last_analysed_at: row.try_get("last_at").map_err(db)?,
        })
    }

    async fn queue_stats(&self, now: NaiveDateTime) -> StoreResult<QueueStats> {
        let rows = sqlx::query(
            "SELECT status, COUNT(*) AS n FROM coach_job WHERE status <> 'DONE' GROUP BY status",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(db)?;
        let mut stats = QueueStats::default();
        for r in &rows {
            let status: String = r.try_get("status").map_err(db)?;
            let n: i64 = r.try_get("n").map_err(db)?;
            match status.as_str() {
                "PENDING" => stats.waiting = n as u32,
                "RETRY" => stats.retrying = n as u32,
                "RUNNING" => stats.running = n as u32,
                "DEAD" => stats.dead = n as u32,
                _ => {}
            }
        }
        let oldest: Option<NaiveDateTime> =
            sqlx::query("SELECT MIN(run_after) AS oldest FROM coach_job WHERE status = 'PENDING' AND run_after <= ?")
                .bind(now)
                .fetch_one(&self.pool)
                .await
                .map_err(db)?
                .try_get("oldest")
                .map_err(db)?;
        stats.oldest_wait_seconds = oldest.map_or(0, |o| (now - o).num_seconds().max(0) as u64);
        Ok(stats)
    }
}
