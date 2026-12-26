//! The storage contract. Every scenario runs against the in-memory store, and against MySQL when
//! `CHESS_TEST_DATABASE_URL` points at a scratch database (the tests make their own unique ids and never delete anything,
//! so they can share it and run in parallel).

use std::sync::Arc;
use std::time::Duration;

use chess_server::store::*;
use chrono::{Duration as Span, NaiveDate, NaiveDateTime};

fn at(date: &str, time: &str) -> NaiveDateTime {
    NaiveDateTime::parse_from_str(&format!("{date} {time}"), "%Y-%m-%d %H:%M:%S").unwrap()
}

fn day(date: &str) -> NaiveDate {
    NaiveDate::parse_from_str(date, "%Y-%m-%d").unwrap()
}

fn unique(prefix: &str) -> String {
    format!("{prefix}-{}", uuid::Uuid::new_v4().simple())
}

/// A server instance name: at most 12 lower-case letters and digits, like a real one.
fn instance_name() -> String {
    format!("t{}", &uuid::Uuid::new_v4().simple().to_string()[..8])
}

async fn mysql() -> Option<Arc<MySqlStore>> {
    let Ok(url) = std::env::var("CHESS_TEST_DATABASE_URL") else {
        eprintln!("skipped: CHESS_TEST_DATABASE_URL is not set, so MySQL was not tested");
        return None;
    };
    let store = MySqlStore::connect(&DatabaseSettings {
        url,
        max_connections: 10,
        acquire_timeout: Duration::from_secs(10),
        id_block_size: 1_000_000,
        id_auto_extend: true,
    })
    .await
    .expect("the test database is reachable");
    store.migrate().await.expect("the migrations run");
    Some(Arc::new(store))
}

fn moves(n: usize) -> Vec<MoveRec> {
    let line = [
        "e2e4", "e7e5", "g1f3", "b8c6", "f1c4", "g8f6", "d2d3", "f8c5", "c2c3", "d7d6", "b1d2",
        "a7a6",
    ];
    (0..n)
        .map(|i| MoveRec {
            uci: line[i % line.len()].into(),
            san: format!("m{i}"),
            class: (i == 1).then(|| "Blunder".to_string()),
            think_ms: None,
        })
        .collect()
}

fn game(id: &str, owner: &str, plies: usize, when: NaiveDateTime) -> GameRecord {
    GameRecord {
        id: id.into(),
        owner: Some(owner.into()),
        mode: "PLAY".into(),
        human_color: "BLACK".into(),
        skill_level: Some(7),
        start_fen: "rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1".into(),
        fen: "r1bqkb1r/1ppp1ppp/p1n2n2/2b1p3/2B1P3/2PP1N2/PP1N1PPP/R1BQK2R w KQkq - 0 7".into(),
        moves: moves(plies),
        result: None,
        analysis: None,
        turn_started_at: None,
        version: 0,
        created_at: when,
        updated_at: when,
    }
}

fn a_match(
    id: &str,
    instance: &str,
    status: &str,
    white: &str,
    black: &str,
    plies: usize,
    when: NaiveDateTime,
) -> MatchRecord {
    MatchRecord {
        id: id.into(),
        instance: instance.into(),
        status: status.into(),
        initial_ms: Some(300_000),
        increment_ms: Some(3_000),
        white: Some(SeatRec {
            subject: white.into(),
            name: white.to_uppercase(),
        }),
        black: Some(SeatRec {
            subject: black.into(),
            name: black.to_uppercase(),
        }),
        start_fen: "rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1".into(),
        moves: moves(plies),
        result: None,
        white_ms: 250_000,
        black_ms: 199_999,
        running: Some("WHITE".into()),
        draw_offer: None,
        seq: 1,
        created_at: when,
        updated_at: when,
        finished_at: None,
    }
}

fn puzzle(
    subject: &str,
    source: &str,
    ply: u32,
    kind: &str,
    loss: i32,
    created_for: &str,
) -> PuzzleRecord {
    PuzzleRecord {
        id: unique("pz"),
        subject: subject.into(),
        source_kind: "MATCH".into(),
        source_id: source.into(),
        ply,
        game_date: day("2026-12-05"),
        fen: "r1bqkb1r/pppp1ppp/2n2n2/4p3/2B1P3/5N2/PPPP1PPP/RNBQK2R w KQkq - 4 4".into(),
        side: "WHITE".into(),
        played_uci: "d2d3".into(),
        played_san: "d3".into(),
        kind: kind.into(),
        loss_cp: loss,
        solution_uci: "f3g5".into(),
        solution_san: "Ng5".into(),
        accepted: vec!["f3g5".into(), "c2c3".into()],
        line_san: vec!["Ng5".into(), "d5".into()],
        depth: 12,
        status: "NEW".into(),
        attempts: 0,
        created_for: day(created_for),
        created_at: at(created_for, "03:00:00") + Span::seconds(ply as i64),
        solved_at: None,
    }
}

// ---------------------------------------------------------------------- the scenarios

async fn games_are_stored_and_guarded_by_version(store: &dyn Store) {
    let id = uuid::Uuid::new_v4().to_string();
    let t = at("2026-12-06", "10:00:00");
    let mut g = game(&id, &unique("alice"), 4, t);
    store.insert_game(&g).await.unwrap();
    assert_eq!(store.load_game("no-such-game").await.unwrap(), None);

    let loaded = store.load_game(&id).await.unwrap().unwrap();
    assert_eq!(
        loaded, g,
        "what was written is what is read, moves and grade included"
    );
    assert_eq!(loaded.moves[1].class.as_deref(), Some("Blunder"));

    // A writer that read version 0 may write once.
    g.moves = moves(6);
    g.updated_at = t + Span::minutes(1);
    g.result = Some(ResultRec {
        outcome: "BLACK_WIN".into(),
        reason: "RESIGNATION".into(),
    });
    assert_eq!(store.update_game(&g).await.unwrap(), 1);
    let again = store.update_game(&g).await;
    assert_eq!(
        again,
        Err(StoreError::Conflict),
        "a second write from the same old copy is refused"
    );

    let loaded = store.load_game(&id).await.unwrap().unwrap();
    assert_eq!(loaded.version, 1);
    assert_eq!(loaded.moves.len(), 6);
    assert_eq!(loaded.result, g.result);
    assert_eq!(loaded.created_at, t, "the creation time never changes");

    g.version = 1;
    assert_eq!(store.update_game(&g).await.unwrap(), 2);

    // Writing a game that does not exist is a conflict too, never a silent insert.
    let ghost = game(&uuid::Uuid::new_v4().to_string(), "nobody", 2, t);
    assert_eq!(store.update_game(&ghost).await, Err(StoreError::Conflict));
    // And an id cannot be inserted twice.
    assert!(store.insert_game(&g).await.is_err());
}

async fn matches_keep_the_newest_write(store: &dyn Store) {
    let id = unique("m")[..32].to_string();
    let instance = instance_name();
    let t = at("2026-12-06", "10:00:00");
    let mut m = a_match(&id, &instance, "IN_PROGRESS", "alice", "bob", 4, t);
    store.save_match(&m).await.unwrap();
    assert_eq!(store.load_match(&id).await.unwrap().unwrap(), m);

    m.seq = 3;
    m.moves = moves(6);
    m.draw_offer = Some("BLACK".into());
    m.white_ms = 100;
    store.save_match(&m).await.unwrap();

    // An older write turns up late.
    let mut late = m.clone();
    late.seq = 2;
    late.moves = moves(5);
    late.draw_offer = None;
    store.save_match(&late).await.unwrap();
    let kept = store.load_match(&id).await.unwrap().unwrap();
    assert_eq!(kept.seq, 3);
    assert_eq!(kept.moves.len(), 6, "the late write changed nothing");
    assert_eq!(kept.draw_offer.as_deref(), Some("BLACK"));
    assert_eq!(kept.white_ms, 100);

    // Live matches: this instance's, waiting or in progress only.
    let other = unique("m")[..32].to_string();
    store
        .save_match(&a_match(
            &other,
            "someone-else",
            "IN_PROGRESS",
            "x",
            "y",
            2,
            t,
        ))
        .await
        .unwrap();
    let done = unique("m")[..32].to_string();
    let mut finished = a_match(&done, &instance, "FINISHED", "alice", "bob", 20, t);
    finished.finished_at = Some(t + Span::minutes(9));
    finished.result = Some(ResultRec {
        outcome: "DRAW".into(),
        reason: "AGREEMENT".into(),
    });
    store.save_match(&finished).await.unwrap();
    let live = store.live_matches(&instance).await.unwrap();
    assert_eq!(live.len(), 1);
    assert_eq!(live[0].id, id);

    // The match ends: the same row moves to FINISHED, and is no longer live.
    m.seq = 4;
    m.status = "FINISHED".into();
    m.finished_at = Some(t + Span::minutes(10));
    m.result = Some(ResultRec {
        outcome: "WHITE_WIN".into(),
        reason: "CHECKMATE".into(),
    });
    store.save_match(&m).await.unwrap();
    assert!(store.live_matches(&instance).await.unwrap().is_empty());
    let loaded = store.load_match(&id).await.unwrap().unwrap();
    assert_eq!(loaded.result, m.result);
    assert_eq!(loaded.finished_at, m.finished_at);
}

async fn the_day_is_claimed_once(store: Arc<dyn Store>) {
    let who = unique("carol");
    let today = day("2026-12-06");
    let now = at("2026-12-06", "03:00:00");

    // Eight tries at the same moment: exactly one gets the day.
    let tries: Vec<_> = (0..8)
        .map(|_| {
            let store = store.clone();
            let who = who.clone();
            tokio::spawn(async move { store.claim_run(&who, today, now).await.unwrap() })
        })
        .collect();
    let mut won = 0;
    for t in tries {
        won += usize::from(t.await.unwrap());
    }
    assert_eq!(won, 1, "of eight simultaneous claims, one wins");

    // A little later the same day: no.
    assert!(
        !store
            .claim_run(&who, today, now + Span::minutes(30))
            .await
            .unwrap()
    );
    // Tomorrow: yes, once.
    let tomorrow = day("2026-12-07");
    assert!(
        store
            .claim_run(&who, tomorrow, at("2026-12-07", "03:00:00"))
            .await
            .unwrap()
    );
    assert!(
        !store
            .claim_run(&who, tomorrow, at("2026-12-07", "03:10:00"))
            .await
            .unwrap()
    );

    // The run says how it ended.
    store
        .finish_run(
            &who,
            &RunOutcome {
                games_scanned: 3,
                puzzles_made: 2,
                message: None,
            },
            at("2026-12-07", "03:05:00"),
        )
        .await
        .unwrap();
    let summary = store.puzzle_summary(&who).await.unwrap();
    assert_eq!(summary.last_run_date, Some(tomorrow));
    assert_eq!(summary.last_run_status.as_deref(), Some("DONE"));
    assert_eq!(summary.last_run_puzzles, Some(2));
}

async fn a_released_day_can_be_claimed_again(store: &dyn Store) {
    let who = unique("dave");
    let yesterday = at("2026-12-05", "03:00:00");
    assert!(
        store
            .claim_run(&who, day("2026-12-05"), yesterday)
            .await
            .unwrap()
    );
    store
        .finish_run(
            &who,
            &RunOutcome {
                games_scanned: 1,
                puzzles_made: 1,
                message: None,
            },
            yesterday,
        )
        .await
        .unwrap();

    let now = at("2026-12-06", "03:00:00");
    assert!(store.claim_run(&who, day("2026-12-06"), now).await.unwrap());
    // The engine was down: the day is given back, and yesterday is still the last run.
    store
        .release_run(&who, "the engine is down", now)
        .await
        .unwrap();
    let summary = store.puzzle_summary(&who).await.unwrap();
    assert_eq!(summary.last_run_date, Some(day("2026-12-05")));
    assert_eq!(summary.last_run_status.as_deref(), Some("FAILED"));
    assert!(
        store
            .claim_run(&who, day("2026-12-06"), now + Span::minutes(10))
            .await
            .unwrap()
    );

    // A person whose very first run is handed back has never had one.
    let newcomer = unique("fay");
    assert!(
        store
            .claim_run(&newcomer, day("2026-12-06"), now)
            .await
            .unwrap()
    );
    store
        .release_run(&newcomer, "the engine is down", now)
        .await
        .unwrap();
    let summary = store.puzzle_summary(&newcomer).await.unwrap();
    assert_eq!(
        (summary.last_run_date, summary.last_run_status),
        (None, None),
        "no run has happened yet"
    );
    assert!(
        store
            .claim_run(&newcomer, day("2026-12-06"), now + Span::minutes(1))
            .await
            .unwrap()
    );
}

async fn a_run_that_died_can_be_taken_over(store: &dyn Store) {
    let who = unique("erin");
    let today = day("2026-12-06");
    let start = at("2026-12-06", "03:00:00");
    assert!(store.claim_run(&who, today, start).await.unwrap());
    assert!(
        !store
            .claim_run(&who, today, start + Span::minutes(STALE_RUN_MINUTES - 1))
            .await
            .unwrap(),
        "still running"
    );
    assert!(
        store
            .claim_run(&who, today, start + Span::minutes(STALE_RUN_MINUTES + 1))
            .await
            .unwrap(),
        "the first one is taken to have died"
    );
}

async fn games_are_found_for_the_people_who_played_them(store: &dyn Store) {
    let now = at("2026-12-06", "12:00:00");
    let today = day("2026-12-06");
    let (alice, bob, frank) = (unique("alice"), unique("bob"), unique("frank"));

    // A finished match, alice White and bob Black. A game against Stockfish by frank that went quiet two hours ago.
    // A short match, a game still being played, and an old game, none of which count.
    let m = unique("m")[..32].to_string();
    let mut finished = a_match(
        &m,
        "main",
        "FINISHED",
        &alice,
        &bob,
        12,
        now - Span::hours(3),
    );
    finished.finished_at = Some(now - Span::hours(1));
    store.save_match(&finished).await.unwrap();
    let short = unique("m")[..32].to_string();
    let mut tiny = a_match(
        &short,
        "main",
        "FINISHED",
        &alice,
        &bob,
        4,
        now - Span::hours(3),
    );
    tiny.finished_at = Some(now - Span::hours(1));
    store.save_match(&tiny).await.unwrap();
    let g = uuid::Uuid::new_v4().to_string();
    store
        .insert_game(&game(&g, &frank, 14, now - Span::hours(2)))
        .await
        .unwrap();
    let live_game = uuid::Uuid::new_v4().to_string();
    store
        .insert_game(&game(&live_game, &frank, 14, now - Span::minutes(5)))
        .await
        .unwrap();
    let old_game = uuid::Uuid::new_v4().to_string();
    store
        .insert_game(&game(&old_game, &frank, 14, now - Span::days(40)))
        .await
        .unwrap();

    let due = store.users_due(today, now, 1000).await.unwrap();
    for who in [&alice, &bob, &frank] {
        assert!(due.contains(who), "{who} has a game to look at");
    }

    let a = store.unscanned_sources(&alice, now, 10).await.unwrap();
    assert_eq!(a.len(), 1, "only the long enough match");
    assert_eq!(
        (a[0].kind.as_str(), a[0].id.as_str(), a[0].color.as_str()),
        ("MATCH", m.as_str(), "WHITE")
    );
    assert_eq!(a[0].moves.len(), 12);
    let b = store.unscanned_sources(&bob, now, 10).await.unwrap();
    assert_eq!(b[0].color, "BLACK", "each person gets their own side");
    let f = store.unscanned_sources(&frank, now, 10).await.unwrap();
    assert_eq!(
        f.len(),
        1,
        "not the game still being played, not the old one"
    );
    assert_eq!(
        (f[0].kind.as_str(), f[0].id.as_str(), f[0].color.as_str()),
        ("GAME", g.as_str(), "BLACK")
    );

    // Once a game has been looked at for a person it is not offered again, and they are no longer due for it.
    store
        .mark_scanned(&alice, "MATCH", &m, 2, now)
        .await
        .unwrap();
    assert!(
        store
            .unscanned_sources(&alice, now, 10)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        store.unscanned_sources(&bob, now, 10).await.unwrap().len(),
        1,
        "bob's own look is separate"
    );
    let due = store.users_due(today, now, 1000).await.unwrap();
    assert!(!due.contains(&alice));
    assert!(due.contains(&bob));

    // A person who has had today's run is not due until tomorrow.
    assert!(store.claim_run(&bob, today, now).await.unwrap());
    assert!(
        !store
            .users_due(today, now, 1000)
            .await
            .unwrap()
            .contains(&bob)
    );
    assert!(
        store
            .users_due(day("2026-12-07"), now, 1000)
            .await
            .unwrap()
            .contains(&bob)
    );

    // The limit holds.
    assert!(
        store
            .unscanned_sources(&frank, now, 0)
            .await
            .unwrap()
            .is_empty()
    );
}

async fn puzzles_are_served_worst_first_and_never_twice(store: &dyn Store) {
    let who = unique("gina");
    let src = unique("m")[..32].to_string();
    let batch = vec![
        puzzle(&who, &src, 20, "INACCURACY", 60, "2026-12-06"),
        puzzle(&who, &src, 12, "BLUNDER", 350, "2026-12-06"),
        puzzle(&who, &src, 14, "MISSED_MATE", 99_000, "2026-12-06"),
        puzzle(&who, &src, 16, "MISTAKE", 120, "2026-12-06"),
        puzzle(&who, &src, 18, "BLUNDER", 800, "2026-12-05"),
    ];
    assert_eq!(store.insert_puzzles(&batch).await.unwrap(), 5);
    // The same moves again (another run found them again): nothing new.
    let repeat = vec![
        puzzle(&who, &src, 12, "BLUNDER", 350, "2026-12-06"),
        puzzle(&who, &src, 22, "MISTAKE", 150, "2026-12-06"),
    ];
    assert_eq!(
        store.insert_puzzles(&repeat).await.unwrap(),
        1,
        "a move that already has a puzzle is skipped"
    );

    // Oldest day first, then missed mates, blunders, mistakes, inaccuracies; the bigger loss first within a kind.
    let mut order = Vec::new();
    for _ in 0..6 {
        let next = store.next_puzzle(&who).await.unwrap().expect("a puzzle");
        order.push((
            next.created_for.to_string(),
            next.kind.clone(),
            next.loss_cp,
        ));
        store
            .save_puzzle_progress(&next.id, "SOLVED", 1, Some(at("2026-12-06", "20:00:00")))
            .await
            .unwrap();
    }
    assert_eq!(
        order,
        vec![
            ("2026-12-05".into(), "BLUNDER".into(), 800),
            ("2026-12-06".into(), "MISSED_MATE".into(), 99_000),
            ("2026-12-06".into(), "BLUNDER".into(), 350),
            ("2026-12-06".into(), "MISTAKE".into(), 150),
            ("2026-12-06".into(), "MISTAKE".into(), 120),
            ("2026-12-06".into(), "INACCURACY".into(), 60),
        ]
    );
    assert_eq!(store.next_puzzle(&who).await.unwrap(), None, "all solved");
    assert_eq!(store.next_puzzle("nobody-at-all").await.unwrap(), None);
}

async fn puzzles_round_trip_and_are_counted(store: &dyn Store) {
    let who = unique("hank");
    let other = unique("ivy");
    let src = unique("m")[..32].to_string();
    let mut p = puzzle(&who, &src, 12, "BLUNDER", 350, "2026-12-06");
    p.played_san = "Qxb7?!".into();
    store
        .insert_puzzles(&[
            p.clone(),
            puzzle(&who, &src, 14, "MISTAKE", 120, "2026-12-06"),
            puzzle(&other, &src, 12, "BLUNDER", 400, "2026-12-06"),
        ])
        .await
        .unwrap();

    assert_eq!(
        store.get_puzzle(&p.id).await.unwrap().unwrap(),
        p,
        "every field comes back, lists included"
    );
    assert_eq!(store.get_puzzle("no-such-puzzle").await.unwrap(), None);

    store
        .save_puzzle_progress(&p.id, "GAVE_UP", 3, Some(at("2026-12-06", "21:00:00")))
        .await
        .unwrap();
    let after = store.get_puzzle(&p.id).await.unwrap().unwrap();
    assert_eq!((after.status.as_str(), after.attempts), ("GAVE_UP", 3));
    assert_eq!(after.solved_at, Some(at("2026-12-06", "21:00:00")));

    let summary = store.puzzle_summary(&who).await.unwrap();
    assert_eq!((summary.new, summary.solved, summary.gave_up), (1, 0, 1));
    assert_eq!(summary.last_run_date, None, "no run yet");
    assert_eq!(store.list_puzzles(&who, None, 10).await.unwrap().len(), 2);
    assert_eq!(
        store
            .list_puzzles(&who, Some("NEW"), 10)
            .await
            .unwrap()
            .len(),
        1
    );
    assert_eq!(store.list_puzzles(&who, None, 1).await.unwrap().len(), 1);
    assert_eq!(
        store.list_puzzles(&other, None, 10).await.unwrap().len(),
        1,
        "puzzles belong to one person"
    );
}

async fn names_are_compared_exactly(store: &dyn Store) {
    // "Alice" and "alice" are two people, however the database would like to compare them.
    let upper = unique("Case");
    let lower = upper.to_lowercase();
    let src = unique("m")[..32].to_string();
    store
        .insert_puzzles(&[puzzle(&upper, &src, 12, "BLUNDER", 350, "2026-12-06")])
        .await
        .unwrap();
    assert_eq!(store.list_puzzles(&upper, None, 10).await.unwrap().len(), 1);
    assert_eq!(store.list_puzzles(&lower, None, 10).await.unwrap().len(), 0);
    assert!(store.next_puzzle(&lower).await.unwrap().is_none());
}

async fn settings_are_kept_per_person_and_the_last_save_wins(store: &dyn Store) {
    let a = unique("settings-a");
    let b = unique("settings-b");
    assert!(store.load_settings(&a).await.unwrap().is_none());
    let first = SettingsRecord {
        subject: a.clone(),
        words: vec![
            ("BOARD".into(), 0b1_0010_0100),
            ("PIECES".into(), 7),
            ("ON_BOARD".into(), 0),
            ("MOVEMENT".into(), 3),
        ],
        updated_at: at("2026-12-13", "10:00:00"),
    };
    store.save_settings(&first).await.unwrap();
    let mut read = store.load_settings(&a).await.unwrap().expect("saved");
    read.words.sort();
    let mut want = first.clone();
    want.words.sort();
    assert_eq!(read, want);
    // somebody else has nothing
    assert!(store.load_settings(&b).await.unwrap().is_none());
    // a second save replaces the rows, and does not add any
    let second = SettingsRecord {
        words: vec![
            ("BOARD".into(), 1),
            ("PIECES".into(), 0),
            ("ON_BOARD".into(), 63),
            ("MOVEMENT".into(), 0),
        ],
        updated_at: at("2026-12-13", "11:00:00"),
        ..first.clone()
    };
    store.save_settings(&second).await.unwrap();
    let mut read = store.load_settings(&a).await.unwrap().unwrap();
    read.words.sort();
    let mut want = second.clone();
    want.words.sort();
    assert_eq!(read, want);
    // the bits survive whole, including the top of the range
    let big = SettingsRecord {
        words: vec![("BOARD".into(), u32::MAX)],
        updated_at: at("2026-12-13", "12:00:00"),
        ..first
    };
    store.save_settings(&big).await.unwrap();
    let read = store.load_settings(&a).await.unwrap().unwrap();
    assert!(read.words.contains(&("BOARD".to_string(), u32::MAX)));
    // names are compared exactly, like everywhere else
    assert!(
        store
            .load_settings(&a.to_uppercase())
            .await
            .unwrap()
            .is_none()
    );
}

async fn a_review_is_held_by_one_pass_at_a_time(store: &dyn Store) {
    let id = uuid::Uuid::new_v4().to_string();
    let now = at("2026-03-01", "10:00:00");
    assert!(
        store.review_request(&id, now).await.unwrap(),
        "the first starts a pass"
    );
    assert!(!store.review_request(&id, now).await.unwrap());
    assert!(
        !store.review_request(&id, now).await.unwrap(),
        "asking twice changes nothing"
    );
    assert_eq!(store.review_state(&id, now).await.unwrap(), (true, None));
    assert!(
        store.review_continue(&id, now).await.unwrap(),
        "go round once more"
    );
    assert!(!store.review_continue(&id, now).await.unwrap(), "then stop");
    assert_eq!(store.review_state(&id, now).await.unwrap(), (false, None));

    assert!(store.review_request(&id, now).await.unwrap());
    store.review_fail(&id, "the engine is down").await.unwrap();
    let (running, error) = store.review_state(&id, now).await.unwrap();
    assert!(!running);
    assert_eq!(error.as_deref(), Some("the engine is down"));
    assert!(store.review_request(&id, now).await.unwrap());
    store.review_progress(&id, now).await.unwrap();
    assert_eq!(store.review_state(&id, now).await.unwrap(), (true, None));
    // A server that died leaves nothing stuck.
    let later = now + chrono::Duration::seconds(REVIEW_LEASE_SECONDS + 1);
    assert!(store.review_request(&id, later).await.unwrap());

    store.save_eval(&id, "fen-a", "1").await.unwrap();
    store.save_eval(&id, "fen-a", "2").await.unwrap();
    store.save_eval(&id, "fen-b", "3").await.unwrap();
    let mut evals = store.load_evals(&id).await.unwrap();
    evals.sort();
    assert_eq!(
        evals,
        [("fen-a".into(), "2".into()), ("fen-b".into(), "3".into())]
    );
}

async fn a_ticket_works_once_and_expires(store: &dyn Store) {
    let now = at("2026-03-01", "10:00:00");
    let soon = now + chrono::Duration::seconds(30);
    let (ticket, old) = (unique("ticket"), unique("old"));
    store
        .save_ticket(&ticket, "alice", "main-1", soon, now)
        .await
        .unwrap();
    store
        .save_ticket(&old, "alice", "main-1", soon, now)
        .await
        .unwrap();
    assert_eq!(
        store.redeem_ticket(&ticket, now).await.unwrap(),
        Some(("alice".into(), "main-1".into()))
    );
    assert_eq!(store.redeem_ticket(&ticket, now).await.unwrap(), None);
    assert_eq!(store.redeem_ticket(&old, soon).await.unwrap(), None);
}

async fn everything(store: Arc<dyn Store>) {
    a_review_is_held_by_one_pass_at_a_time(store.as_ref()).await;
    a_ticket_works_once_and_expires(store.as_ref()).await;
    store.ping().await.unwrap();
    games_are_stored_and_guarded_by_version(&*store).await;
    matches_keep_the_newest_write(&*store).await;
    the_day_is_claimed_once(store.clone()).await;
    a_released_day_can_be_claimed_again(&*store).await;
    a_run_that_died_can_be_taken_over(&*store).await;
    games_are_found_for_the_people_who_played_them(&*store).await;
    puzzles_are_served_worst_first_and_never_twice(&*store).await;
    puzzles_round_trip_and_are_counted(&*store).await;
    names_are_compared_exactly(&*store).await;
    settings_are_kept_per_person_and_the_last_save_wins(&*store).await;
}

#[tokio::test]
async fn the_memory_store_keeps_the_contract() {
    everything(Arc::new(MemoryStore::new())).await;
}

#[tokio::test]
async fn the_mysql_store_keeps_the_contract() {
    if let Some(store) = mysql().await {
        everything(store).await;
    }
}

#[tokio::test]
async fn migrating_twice_changes_nothing() {
    if let Some(store) = mysql().await {
        store
            .migrate()
            .await
            .expect("running the migrations again is harmless");
    }
}

#[tokio::test]
async fn an_unreachable_database_is_reported_not_hidden() {
    let result = MySqlStore::connect(&DatabaseSettings {
        url: "mysql://nobody:nothing@127.0.0.1:1/none".into(),
        max_connections: 1,
        acquire_timeout: Duration::from_secs(2),
        id_block_size: 1_000_000,
        id_auto_extend: true,
    })
    .await;
    assert!(matches!(result, Err(StoreError::Unavailable(_))));
}

#[tokio::test]
async fn a_slow_statement_is_written_to_the_application_log() {
    let Some(store) = mysql().await else { return };
    let dir = tempfile::tempdir().unwrap();
    let (dispatch, guard) =
        logbook::build(logbook::Config::new(dir.path()).console(logbook::Console::new().off()))
            .unwrap();
    {
        let _default = tracing::dispatcher::set_default(&dispatch);
        // The database itself sleeps for 0.45 s: slower than the 300 ms limit, and a quick one for comparison.
        sqlx::query("SELECT SLEEP(0.45)")
            .execute(store.pool())
            .await
            .unwrap();
        sqlx::query("SELECT 1").execute(store.pool()).await.unwrap();
    }
    drop(guard);
    let app = std::fs::read_to_string(dir.path().join("app.log")).unwrap_or_default();
    let slow: Vec<&str> = app.lines().filter(|l| l.contains("SLEEP(0.45)")).collect();
    assert_eq!(slow.len(), 1, "{app}");
    assert!(
        slow[0].contains(" WARN  APP    ") && slow[0].contains("slow statement"),
        "{}",
        slow[0]
    );
    assert!(
        !app.contains("SELECT 1\n"),
        "a quick statement is not logged: {app}"
    );
}
