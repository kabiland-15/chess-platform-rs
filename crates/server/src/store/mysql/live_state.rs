//! A game's review and the WebSocket tickets, in MySQL.

use chrono::NaiveDateTime;
use sqlx::Row;

use super::{MySqlStore, StoreResult, db};
use crate::store::{MAX_REVIEWED_POSITIONS, REVIEW_LEASE_SECONDS};

fn lease(now: NaiveDateTime) -> NaiveDateTime {
    now + chrono::Duration::seconds(REVIEW_LEASE_SECONDS)
}

impl MySqlStore {
    async fn game_owner(&self, game_id: &str) -> StoreResult<Option<String>> {
        let row = sqlx::query("SELECT owner FROM games WHERE id = ?")
            .bind(game_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(db)?;
        match row {
            Some(r) => r.try_get("owner").map_err(db),
            None => Ok(None),
        }
    }

    pub(super) async fn put_eval(&self, game_id: &str, fen: &str, eval: &str) -> StoreResult<()> {
        let owner = self.game_owner(game_id).await?;
        let pk = self.next_id(owner.as_deref()).await?;
        sqlx::query(
            "INSERT INTO game_evals (pk, game_id, fen, eval) VALUES (?, ?, ?, ?) \
             ON DUPLICATE KEY UPDATE eval = VALUES(eval)",
        )
        .bind(pk)
        .bind(game_id)
        .bind(fen)
        .bind(eval)
        .execute(&self.pool)
        .await
        .map_err(db)?;
        // Past the limit, the oldest go. The newest have the largest numbers within one account's block.
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM game_evals WHERE game_id = ?")
            .bind(game_id)
            .fetch_one(&self.pool)
            .await
            .map_err(db)?;
        let over = count - MAX_REVIEWED_POSITIONS as i64;
        if over > 0 {
            sqlx::query("DELETE FROM game_evals WHERE game_id = ? ORDER BY pk LIMIT ?")
                .bind(game_id)
                .bind(over)
                .execute(&self.pool)
                .await
                .map_err(db)?;
        }
        Ok(())
    }

    pub(super) async fn get_evals(&self, game_id: &str) -> StoreResult<Vec<(String, String)>> {
        let rows = sqlx::query("SELECT fen, eval FROM game_evals WHERE game_id = ?")
            .bind(game_id)
            .fetch_all(&self.pool)
            .await
            .map_err(db)?;
        rows.iter()
            .map(|r| {
                Ok((
                    r.try_get("fen").map_err(db)?,
                    r.try_get("eval").map_err(db)?,
                ))
            })
            .collect()
    }

    pub(super) async fn start_review(
        &self,
        game_id: &str,
        now: NaiveDateTime,
    ) -> StoreResult<bool> {
        // One statement takes a free (or lapsed) review; of any number of callers one changes the row.
        let take = "UPDATE game_reviews SET lease_until = ?, again = 0 \
                    WHERE game_id = ? AND (lease_until IS NULL OR lease_until <= ?)";
        let taken = sqlx::query(take)
            .bind(lease(now))
            .bind(game_id)
            .bind(now)
            .execute(&self.pool)
            .await
            .map_err(db)?
            .rows_affected();
        if taken == 1 {
            return Ok(true);
        }
        let told =
            sqlx::query("UPDATE game_reviews SET again = 1 WHERE game_id = ? AND lease_until > ?")
                .bind(game_id)
                .bind(now)
                .execute(&self.pool)
                .await
                .map_err(db)?
                .rows_affected();
        // No rows changed also when `again` was already set, so look.
        let exists = sqlx::query("SELECT 1 FROM game_reviews WHERE game_id = ?")
            .bind(game_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(db)?
            .is_some();
        if told == 1 || exists {
            return Ok(false);
        }
        let owner = self.game_owner(game_id).await?;
        let pk = self.next_id(owner.as_deref()).await?;
        let made = sqlx::query(
            "INSERT IGNORE INTO game_reviews (pk, game_id, lease_until, again) VALUES (?, ?, ?, 0)",
        )
        .bind(pk)
        .bind(game_id)
        .bind(lease(now))
        .execute(&self.pool)
        .await
        .map_err(db)?
        .rows_affected();
        Ok(made == 1)
    }

    pub(super) async fn go_on_reviewing(
        &self,
        game_id: &str,
        now: NaiveDateTime,
    ) -> StoreResult<bool> {
        let again = sqlx::query(
            "UPDATE game_reviews SET again = 0, lease_until = ? WHERE game_id = ? AND again = 1",
        )
        .bind(lease(now))
        .bind(game_id)
        .execute(&self.pool)
        .await
        .map_err(db)?
        .rows_affected();
        if again == 1 {
            return Ok(true);
        }
        let stopped = sqlx::query(
            "UPDATE game_reviews SET lease_until = NULL WHERE game_id = ? AND again = 0",
        )
        .bind(game_id)
        .execute(&self.pool)
        .await
        .map_err(db)?
        .rows_affected();
        if stopped == 1 {
            return Ok(false);
        }
        // Asked for again between the two statements.
        Ok(
            sqlx::query("UPDATE game_reviews SET again = 0 WHERE game_id = ? AND again = 1")
                .bind(game_id)
                .execute(&self.pool)
                .await
                .map_err(db)?
                .rows_affected()
                == 1,
        )
    }

    pub(super) async fn end_review(&self, game_id: &str, error: &str) -> StoreResult<()> {
        sqlx::query(
            "UPDATE game_reviews SET lease_until = NULL, again = 0, error = ? WHERE game_id = ?",
        )
        .bind(error.chars().take(500).collect::<String>())
        .bind(game_id)
        .execute(&self.pool)
        .await
        .map(|_| ())
        .map_err(db)
    }

    /// A search succeeded: the old error no longer applies, and the pass keeps its hold.
    pub(super) async fn keep_review(&self, game_id: &str, now: NaiveDateTime) -> StoreResult<()> {
        sqlx::query("UPDATE game_reviews SET error = NULL, lease_until = ? WHERE game_id = ?")
            .bind(lease(now))
            .bind(game_id)
            .execute(&self.pool)
            .await
            .map(|_| ())
            .map_err(db)
    }

    pub(super) async fn read_review(
        &self,
        game_id: &str,
        now: NaiveDateTime,
    ) -> StoreResult<(bool, Option<String>)> {
        let row = sqlx::query("SELECT lease_until, error FROM game_reviews WHERE game_id = ?")
            .bind(game_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(db)?;
        let Some(row) = row else {
            return Ok((false, None));
        };
        let until: Option<NaiveDateTime> = row.try_get("lease_until").map_err(db)?;
        Ok((
            until.is_some_and(|u| u > now),
            row.try_get("error").map_err(db)?,
        ))
    }

    pub(super) async fn put_ticket(
        &self,
        ticket: &str,
        subject: &str,
        match_id: &str,
        expires: NaiveDateTime,
        now: NaiveDateTime,
    ) -> StoreResult<()> {
        sqlx::query("DELETE FROM ws_tickets WHERE expires_at <= ? LIMIT 100")
            .bind(now)
            .execute(&self.pool)
            .await
            .map_err(db)?;
        let pk = self.next_id(Some(subject)).await?;
        sqlx::query(
            "INSERT INTO ws_tickets (pk, ticket_hash, subject, match_id, expires_at) VALUES (?, SHA2(?, 256), ?, ?, ?)",
        )
        .bind(pk)
        .bind(ticket)
        .bind(subject)
        .bind(match_id)
        .bind(expires)
        .execute(&self.pool)
        .await
        .map(|_| ())
        .map_err(db)
    }

    pub(super) async fn take_ticket(
        &self,
        ticket: &str,
        now: NaiveDateTime,
    ) -> StoreResult<Option<(String, String)>> {
        let mut tx = self.pool.begin().await.map_err(db)?;
        // The row lock makes a ticket work once however many present it at the same moment.
        let row = sqlx::query(
            "SELECT pk, subject, match_id, expires_at FROM ws_tickets WHERE ticket_hash = SHA2(?, 256) FOR UPDATE",
        )
        .bind(ticket)
        .fetch_optional(&mut *tx)
        .await
        .map_err(db)?;
        let Some(row) = row else {
            tx.rollback().await.map_err(db)?;
            return Ok(None);
        };
        let pk: u64 = row.try_get("pk").map_err(db)?;
        sqlx::query("DELETE FROM ws_tickets WHERE pk = ?")
            .bind(pk)
            .execute(&mut *tx)
            .await
            .map_err(db)?;
        tx.commit().await.map_err(db)?;
        let expires: NaiveDateTime = row.try_get("expires_at").map_err(db)?;
        if expires <= now {
            return Ok(None);
        }
        Ok(Some((
            row.try_get("subject").map_err(db)?,
            row.try_get("match_id").map_err(db)?,
        )))
    }
}
