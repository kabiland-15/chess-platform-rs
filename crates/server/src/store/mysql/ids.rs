//! Where primary keys come from.
//!
//! Each account has a block of numbers in its `users` row, and every row written for that person takes the next one,
//! whichever table it goes in. Blocks never overlap, so no two rows of any two tables have the same number. Nothing is
//! held in memory: every number is taken by one `UPDATE` in the database, so any number of servers and workers can share
//! one database.
//!
//! Numbers are taken outside the caller's transaction. A write that fails therefore leaves a gap, which costs nothing.

use std::ops::Range;

use sqlx::{MySqlConnection, Row};

use super::{MySqlStore, StoreError, StoreResult, db};

/// The account for rows that belong to nobody in particular.
pub const SYSTEM: &str = "@system";

/// The row of `id_allocator`. Below the first number that is ever handed out.
const ALLOCATOR: u64 = 999_999;
/// Numbers are kept within a signed 64-bit "long", so any program can hold one.
const LARGEST: u64 = i64::MAX as u64;

/// What `users` says about one account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IdRange {
    pub user_id: u64,
    pub subject: String,
    pub range_start: u64,
    pub range_end: u64,
    pub last_used: u64,
    pub block_size: u64,
}

impl IdRange {
    /// How many numbers are left in the block in use.
    pub fn left(&self) -> u64 {
        self.range_end - self.last_used
    }
}

/// Takes the next `size` numbers nobody has, and returns the first.
async fn take_block(conn: &mut MySqlConnection, size: u64) -> StoreResult<u64> {
    let done = sqlx::query(
        "UPDATE id_allocator SET next_start = LAST_INSERT_ID(next_start) + ? WHERE id = ? AND next_start <= ?",
    )
    .bind(size)
    .bind(ALLOCATOR)
    .bind(LARGEST - size)
    .execute(conn)
    .await
    .map_err(db)?;
    if done.rows_affected() != 1 {
        return Err(StoreError::Unavailable(
            "there are no id numbers left to give out".into(),
        ));
    }
    Ok(done.last_insert_id())
}

impl MySqlStore {
    /// The `users` row of an account, if it has one.
    pub async fn id_range(&self, subject: &str) -> StoreResult<Option<IdRange>> {
        let row = sqlx::query("SELECT * FROM users WHERE subject = ?")
            .bind(subject)
            .fetch_optional(&self.pool)
            .await
            .map_err(db)?;
        row.map(|r| {
            Ok(IdRange {
                user_id: r.try_get("id")?,
                subject: r.try_get("subject")?,
                range_start: r.try_get("range_start")?,
                range_end: r.try_get("range_end")?,
                last_used: r.try_get("last_used")?,
                block_size: r.try_get("block_size")?,
            })
        })
        .transpose()
        .map_err(|e: sqlx::Error| db(e))
    }

    /// Gives an account its `users` row and first block, unless it has one already.
    pub async fn ensure_user(&self, subject: &str) -> StoreResult<()> {
        if self.id_range(subject).await?.is_some() {
            return Ok(());
        }
        let size = self.block_size;
        let mut tx = self.pool.begin().await.map_err(db)?;
        let start = take_block(&mut tx, size).await?;
        let end = start + size - 1;
        // The row itself takes the first number of the block and its range row the second.
        let made = sqlx::query(
            "INSERT IGNORE INTO users (id, subject, range_start, range_end, last_used, block_size, created_at) \
             VALUES (?, ?, ?, ?, ?, ?, UTC_TIMESTAMP(3))",
        )
        .bind(start)
        .bind(subject)
        .bind(start)
        .bind(end)
        .bind(start + 1)
        .bind(size)
        .execute(&mut *tx)
        .await
        .map_err(db)?;
        if made.rows_affected() == 0 {
            // Somebody else made it in between: give the block back.
            return tx.rollback().await.map_err(db);
        }
        sqlx::query(
            "INSERT INTO user_id_ranges (id, user_id, range_start, range_end, created_at) \
             VALUES (?, ?, ?, ?, UTC_TIMESTAMP(3))",
        )
        .bind(start + 1)
        .bind(start)
        .bind(start)
        .bind(end)
        .execute(&mut *tx)
        .await
        .map_err(db)?;
        tx.commit().await.map_err(db)
    }

    /// `count` new numbers in a row for `subject` (`None`: the system account).
    pub async fn ids(&self, subject: Option<&str>, count: u64) -> StoreResult<Range<u64>> {
        let subject = subject.unwrap_or(SYSTEM);
        if count == 0 {
            return Ok(0..0);
        }
        // Twice more than the first try: once after making the account, once after extending it.
        for _ in 0..8 {
            let done = sqlx::query(
                "UPDATE users SET last_used = LAST_INSERT_ID(last_used + ?) WHERE subject = ? AND range_end - last_used >= ?",
            )
            .bind(count)
            .bind(subject)
            .bind(count)
            .execute(&self.pool)
            .await
            .map_err(db)?;
            if done.rows_affected() == 1 {
                let last = done.last_insert_id();
                return Ok(last - count + 1..last + 1);
            }
            match self.id_range(subject).await? {
                None => self.ensure_user(subject).await?,
                // Enough is left after all: somebody else has just extended it.
                Some(range) if range.left() >= count => {}
                Some(range) if self.auto_extend || subject == SYSTEM => {
                    self.extend(subject, range.block_size.max(count + 1), count)
                        .await?;
                }
                Some(range) => {
                    return Err(StoreError::Unavailable(format!(
                        "the account {subject} has used up its id range ({} to {}); extend it with \
                         `chess-server ids extend {subject}`",
                        range.range_start, range.range_end
                    )));
                }
            }
        }
        Err(StoreError::Unavailable(format!(
            "could not get id numbers for {subject}"
        )))
    }

    /// One new number.
    pub async fn next_id(&self, subject: Option<&str>) -> StoreResult<u64> {
        Ok(self.ids(subject, 1).await?.start)
    }

    /// Gives an existing account `size` more numbers, whatever it has left, and returns its row as it is now.
    pub async fn extend_range(&self, subject: &str, size: u64) -> StoreResult<IdRange> {
        self.extend(subject, size, u64::MAX).await?;
        self.id_range(subject)
            .await?
            .ok_or_else(|| StoreError::Unavailable(format!("there is no account {subject}")))
    }

    /// Adds `size` numbers, unless at least `unless_left` are free. The block in use grows where it can (nobody has been
    /// given the numbers right after it); otherwise the account moves to a new block.
    async fn extend(&self, subject: &str, size: u64, unless_left: u64) -> StoreResult<()> {
        if !(2..=LARGEST / 2).contains(&size) {
            return Err(StoreError::Unavailable(format!(
                "{size} is not a usable block size"
            )));
        }
        let mut tx = self.pool.begin().await.map_err(db)?;
        let row =
            sqlx::query("SELECT id, range_end, last_used FROM users WHERE subject = ? FOR UPDATE")
                .bind(subject)
                .fetch_optional(&mut *tx)
                .await
                .map_err(db)?;
        let Some(row) = row else {
            return Err(StoreError::Unavailable(format!(
                "there is no account {subject}"
            )));
        };
        let user: u64 = row.try_get("id").map_err(db)?;
        let end: u64 = row.try_get("range_end").map_err(db)?;
        let used: u64 = row.try_get("last_used").map_err(db)?;
        if end - used >= unless_left {
            return tx.rollback().await.map_err(db);
        }
        let start = take_block(&mut tx, size).await?;
        let new_end = start + size - 1;
        if start == end + 1 {
            sqlx::query("UPDATE users SET range_end = ? WHERE id = ?")
                .bind(new_end)
                .bind(user)
                .execute(&mut *tx)
                .await
                .map_err(db)?;
            sqlx::query(
                "UPDATE user_id_ranges SET range_end = ? WHERE user_id = ? AND range_end = ?",
            )
            .bind(new_end)
            .bind(user)
            .bind(end)
            .execute(&mut *tx)
            .await
            .map_err(db)?;
        } else {
            // The range row takes the first number of the new block.
            sqlx::query(
                "UPDATE users SET range_start = ?, range_end = ?, last_used = ? WHERE id = ?",
            )
            .bind(start)
            .bind(new_end)
            .bind(start)
            .bind(user)
            .execute(&mut *tx)
            .await
            .map_err(db)?;
            sqlx::query(
                "INSERT INTO user_id_ranges (id, user_id, range_start, range_end, created_at) \
                 VALUES (?, ?, ?, ?, UTC_TIMESTAMP(3))",
            )
            .bind(start)
            .bind(user)
            .bind(start)
            .bind(new_end)
            .execute(&mut *tx)
            .await
            .map_err(db)?;
        }
        tx.commit().await.map_err(db)
    }
}
