//! Primary keys: one BIGINT range per account, never shared between tables, and extended when used up.
//! Needs `CHESS_TEST_DATABASE_URL`.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use chess_server::store::{DatabaseSettings, MySqlStore, SYSTEM};

async fn store(block: u64, auto_extend: bool) -> Option<Arc<MySqlStore>> {
    let Ok(url) = std::env::var("CHESS_TEST_DATABASE_URL") else {
        eprintln!("skipped: CHESS_TEST_DATABASE_URL is not set, so MySQL was not tested");
        return None;
    };
    let store = MySqlStore::connect(&DatabaseSettings {
        url,
        max_connections: 10,
        acquire_timeout: Duration::from_secs(10),
        id_block_size: block,
        id_auto_extend: auto_extend,
    })
    .await
    .expect("the test database is reachable");
    store.migrate().await.expect("migrations");
    Some(Arc::new(store))
}

fn person(tag: &str) -> String {
    format!("{tag}-{}", uuid::Uuid::new_v4().simple())
}

#[tokio::test]
async fn numbers_never_repeat_however_many_ask_at_once() {
    let Some(store) = store(20, true).await else {
        return;
    };
    let people: Vec<String> = (0..4).map(|_| person("many")).collect();
    let mut tasks = Vec::new();
    for i in 0..120u64 {
        let store = store.clone();
        let who = people[(i % 4) as usize].clone();
        tasks.push(tokio::spawn(async move {
            let who = (i % 5 != 0).then_some(who);
            store.ids(who.as_deref(), 1 + i % 3).await.expect("numbers")
        }));
    }
    let mut seen = HashSet::new();
    for task in tasks {
        for id in task.await.unwrap() {
            assert!(seen.insert(id), "{id} was given twice");
        }
    }
    // Every block of every account is apart from every other.
    let overlaps: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM user_id_ranges a JOIN user_id_ranges b \
         ON a.id <> b.id AND a.range_start <= b.range_end AND b.range_start <= a.range_end",
    )
    .fetch_one(store.pool())
    .await
    .unwrap();
    assert_eq!(overlaps, 0);
}

#[tokio::test]
async fn a_used_up_range_is_refused_until_extended_when_automatic_extension_is_off() {
    let Some(store) = store(10, false).await else {
        return;
    };
    let who = person("limit");
    // Two of the ten numbers belong to the account's own rows.
    store.ids(Some(&who), 8).await.expect("eight fit");
    let full = store.next_id(Some(&who)).await.unwrap_err().to_string();
    assert!(full.contains("used up its id range"), "{full}");
    let range = store.extend_range(&who, 100).await.expect("extended");
    assert!(range.left() >= 99, "{range:?}");
    let next = store.next_id(Some(&who)).await.expect("room again");
    assert!(next > range.range_start || next > range.last_used - 1);
    // The system account is never stopped.
    store.ids(None, 50).await.expect(SYSTEM);
}

#[tokio::test]
async fn asking_for_more_than_a_block_gets_a_block_big_enough() {
    let Some(store) = store(10, true).await else {
        return;
    };
    let got = store.ids(Some(&person("big")), 500).await.expect("numbers");
    assert_eq!(got.end - got.start, 500);
}
