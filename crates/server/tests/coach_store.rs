//! The coach's storage contract. Every scenario runs against the in-memory store, and against MySQL when
//! `CHESS_TEST_DATABASE_URL` points at a scratch database.
//!
//! The coach looks at **everyone's** games, so a scratch database shared with other tests could show it games that are not
//! this test's. Each run therefore lives in its own stretch of the calendar, centuries from anything else (the window for
//! "recent" games is 30 days), and starts by clearing any job an earlier, interrupted run left behind.

use std::sync::Arc;
use std::time::Duration;

use chess_server::coach::ports::{ImportInfo, ImportSaved, ImportedGame};
use chess_server::coach::{
    AnalysisRecord, CoachStatus, CoachStore, Discovery, GameSummary, NewJob, PlyEval, SideSummary,
};
use chess_server::store::*;
use chrono::{Duration as Span, NaiveDate, NaiveDateTime};

const V: u32 = 1;

fn unique(prefix: &str) -> String {
    format!("{prefix}-{}", uuid::Uuid::new_v4().simple())
}

fn instance_name() -> String {
    format!("t{}", &uuid::Uuid::new_v4().simple().to_string()[..8])
}

/// The start of this run's own stretch of calendar.
fn era() -> NaiveDateTime {
    let days = (uuid::Uuid::new_v4().as_u128() % 20_000) as i64;
    NaiveDate::from_ymd_opt(2200, 1, 1)
        .unwrap()
        .and_hms_opt(12, 0, 0)
        .unwrap()
        + Span::days(days * 2)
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

fn moves(n: usize, think: Option<u32>) -> Vec<MoveRec> {
    let line = [
        "e2e4", "e7e5", "g1f3", "b8c6", "f1c4", "g8f6", "d2d3", "f8c5", "c2c3", "d7d6", "b1d2",
        "a7a6",
    ];
    (0..n)
        .map(|i| MoveRec {
            uci: line[i % line.len()].into(),
            san: format!("m{i}"),
            class: None,
            think_ms: (i % 2 == 0).then_some(think).flatten(),
        })
        .collect()
}

const START: &str = "rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1";

fn game(
    id: &str,
    owner: &str,
    mode: &str,
    color: &str,
    plies: usize,
    updated: NaiveDateTime,
) -> GameRecord {
    GameRecord {
        id: id.into(),
        owner: Some(owner.into()),
        mode: mode.into(),
        human_color: color.into(),
        skill_level: Some(5),
        start_fen: START.into(),
        fen: START.into(),
        moves: moves(plies, Some(1500)),
        result: None,
        analysis: None,
        turn_started_at: None,
        version: 0,
        created_at: updated,
        updated_at: updated,
    }
}

#[allow(clippy::too_many_arguments)]
fn a_match(
    id: &str,
    instance: &str,
    status: &str,
    white: &str,
    black: &str,
    plies: usize,
    finished: Option<NaiveDateTime>,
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
        start_fen: START.into(),
        moves: moves(plies, Some(2500)),
        result: None,
        white_ms: 1,
        black_ms: 1,
        running: None,
        draw_offer: None,
        seq: 1,
        created_at: when,
        updated_at: finished.unwrap_or(when),
        finished_at: finished,
    }
}

fn job(kind: &str, id: &str, priority: u8, run_after: NaiveDateTime, now: NaiveDateTime) -> NewJob {
    NewJob {
        kind: "ANALYSE_GAME".into(),
        dedupe_key: format!("analyse_game:{kind}:{id}:v{V}"),
        source_kind: kind.into(),
        source_id: id.into(),
        priority,
        run_after,
        now,
    }
}

fn analysis(
    kind: &str,
    id: &str,
    white: Option<&str>,
    black: Option<&str>,
    at: NaiveDateTime,
    status: &str,
) -> AnalysisRecord {
    let done = status == "DONE";
    AnalysisRecord {
        source_kind: kind.into(),
        source_id: id.into(),
        version: V,
        status: status.into(),
        reason: (!done).then(|| "only 3 moves".to_string()),
        depth: 12,
        engine: "Stockfish 17".into(),
        plies: 3,
        white: white.map(String::from),
        black: black.map(String::from),
        played_at: at,
        evals: if done {
            vec![
                PlyEval {
                    value: 30,
                    best: Some("e2e4".into()),
                    depth: 12,
                },
                PlyEval {
                    value: -25,
                    best: Some("e7e5".into()),
                    depth: 12,
                },
                PlyEval {
                    value: 100_000,
                    best: None,
                    depth: 0,
                },
            ]
        } else {
            vec![]
        },
        summary: done.then(|| GameSummary {
            white: SideSummary {
                moves: 2,
                avg_win_loss: Some(1.5),
                accuracy: Some(90.25),
                ..Default::default()
            },
            black: SideSummary {
                moves: 1,
                ..Default::default()
            },
        }),
        analysed_at: at,
    }
}

async fn drain(store: &dyn CoachStore) {
    let far = NaiveDate::from_ymd_opt(9000, 1, 1)
        .unwrap()
        .and_hms_opt(0, 0, 0)
        .unwrap();
    while let Some(j) = store.claim_job("sweeper", far, 60).await.unwrap() {
        store.finish_job(j.id, "sweeper", far).await.unwrap();
    }
}

async fn everything(coach: Arc<dyn CoachStore>, store: Arc<dyn Store>) {
    drain(&*coach).await;
    // A stretch of calendar nobody has used lately: an earlier run that was interrupted may have left games in this one's window.
    let mut free = None;
    for _ in 0..50 {
        let now = era();
        let q = Discovery {
            now,
            window_days: 30,
            import_window_days: 90,
            min_plies: 8,
            idle_minutes: 30,
            version: V,
        };
        if coach.discover(&q, 1).await.unwrap().is_empty() {
            free = Some((now, q));
            break;
        }
    }
    let (now, q) = free.expect("a free stretch of calendar");
    let (alice, bob, carol) = (unique("alice"), unique("bob"), unique("carol"));
    let instance = instance_name();

    // ---- which games are worth looking at
    let good_match = unique("m");
    let short_match = unique("m");
    let open_match = unique("m");
    let old_match = unique("m");
    let future_match = unique("m");
    let good_game = unique("g");
    let fresh_game = unique("g");
    let sandbox = unique("g");
    let day = Span::days(1);
    for (id, status, plies, finished) in [
        (&good_match, "FINISHED", 12, Some(now - day)),
        (&short_match, "FINISHED", 4, Some(now - day)),
        (&open_match, "IN_PROGRESS", 12, None),
        (&old_match, "FINISHED", 12, Some(now - Span::days(40))),
        // Finished after the moment being asked about: it cannot be a game of "the last 30 days".
        (&future_match, "FINISHED", 12, Some(now + Span::days(3))),
    ] {
        store
            .save_match(&a_match(
                id,
                &instance,
                status,
                &alice,
                &bob,
                plies,
                finished,
                now - Span::days(41),
            ))
            .await
            .unwrap();
    }
    store
        .insert_game(&game(
            &good_game,
            &alice,
            "PLAY",
            "BLACK",
            12,
            now - Span::hours(2),
        ))
        .await
        .unwrap();
    store
        .insert_game(&game(
            &fresh_game,
            &alice,
            "PLAY",
            "WHITE",
            12,
            now - Span::minutes(5),
        ))
        .await
        .unwrap();
    store
        .insert_game(&game(
            &sandbox,
            &alice,
            "SANDBOX",
            "WHITE",
            12,
            now - Span::hours(2),
        ))
        .await
        .unwrap();

    let found = coach.discover(&q, 50).await.unwrap();
    let ids: Vec<(&str, &str)> = found
        .iter()
        .map(|g| (g.kind.as_str(), g.id.as_str()))
        .collect();
    assert_eq!(
        ids,
        vec![("GAME", good_game.as_str()), ("MATCH", good_match.as_str())],
        "only a long enough, finished, recent, real game; the newest first"
    );
    assert_eq!(coach.count_waiting(&q, &alice).await.unwrap(), 2);
    assert_eq!(
        coach.count_waiting(&q, &bob).await.unwrap(),
        1,
        "Bob only played the match"
    );
    assert_eq!(coach.count_waiting(&q, &carol).await.unwrap(), 0);
    assert_eq!(
        coach.discover(&q, 1).await.unwrap().len(),
        1,
        "the limit applies"
    );

    // ---- reading a game as the coach sees it
    let m = coach
        .load_source("MATCH", &good_match)
        .await
        .unwrap()
        .expect("the match");
    assert_eq!(
        (m.white.as_deref(), m.black.as_deref()),
        (Some(alice.as_str()), Some(bob.as_str()))
    );
    assert_eq!(m.moves.len(), 12);
    assert_eq!(
        m.moves[0].think_ms,
        Some(2500),
        "the thinking time travels with the move"
    );
    assert_eq!(m.moves[1].think_ms, None);
    assert_eq!(m.played_at, now - day);
    let g = coach
        .load_source("GAME", &good_game)
        .await
        .unwrap()
        .expect("the game");
    assert_eq!(
        (g.white.as_deref(), g.black.as_deref()),
        (None, Some(alice.as_str())),
        "Alice played Black; White was the computer"
    );
    assert!(coach.load_source("MATCH", "nope").await.unwrap().is_none());
    assert!(
        coach
            .load_source("ELSEWHERE", &good_match)
            .await
            .unwrap()
            .is_none()
    );

    // ---- the queue
    let before = coach.queue_stats(now).await.unwrap();
    assert!(
        coach
            .enqueue(&job("MATCH", &good_match, 1, now, now))
            .await
            .unwrap()
    );
    assert!(
        !coach
            .enqueue(&job("MATCH", &good_match, 1, now, now))
            .await
            .unwrap(),
        "the same work is queued once"
    );
    assert!(
        coach
            .enqueue(&job("GAME", &good_game, 0, now, now))
            .await
            .unwrap()
    );
    assert_eq!(
        coach.discover(&q, 50).await.unwrap(),
        vec![],
        "queued games are not found again"
    );
    assert_eq!(
        coach.count_waiting(&q, &alice).await.unwrap(),
        2,
        "but they are still waiting for the engine"
    );
    let stats = coach.queue_stats(now + Span::seconds(30)).await.unwrap();
    assert_eq!(stats.waiting, before.waiting + 2);
    assert!(stats.oldest_wait_seconds >= 30);

    let first = coach
        .claim_job("w1", now, 60)
        .await
        .unwrap()
        .expect("a job");
    assert_eq!(
        (first.source_id.as_str(), first.attempts),
        (good_game.as_str(), 1),
        "the more important one first"
    );
    let second = coach
        .claim_job("w1", now, 60)
        .await
        .unwrap()
        .expect("a job");
    assert_eq!(second.source_id, good_match);
    assert!(
        coach.claim_job("w1", now, 60).await.unwrap().is_none(),
        "nothing else is due"
    );

    // A lease keeps others away until it runs out, and a checkpoint extends it. Leases so far: `first` to +60 s, `second` to +60 s.
    assert!(
        coach
            .checkpoint_job(first.id, "w1", "[1,2,3]", now + Span::seconds(30), 60)
            .await
            .unwrap()
    );
    assert!(
        !coach
            .checkpoint_job(first.id, "someone-else", "x", now, 60)
            .await
            .unwrap(),
        "not their job"
    );
    // `first` is now leased to +90 s; `second` ran out at +60 s, so its worker is taken to have died.
    let taken_over = coach
        .claim_job("w2", now + Span::seconds(70), 60)
        .await
        .unwrap()
        .expect("the dead worker's job");
    assert_eq!(
        (taken_over.source_id.as_str(), taken_over.attempts),
        (good_match.as_str(), 2)
    );
    assert_eq!(taken_over.checkpoint, None);
    assert!(
        coach
            .claim_job("w2", now + Span::seconds(70), 60)
            .await
            .unwrap()
            .is_none(),
        "the rest are leased"
    );
    // The old worker can no longer finish, fail or checkpoint it.
    coach
        .finish_job(second.id, "w1", now + Span::seconds(71))
        .await
        .unwrap();
    assert!(
        !coach
            .checkpoint_job(second.id, "w1", "late", now + Span::seconds(71), 60)
            .await
            .unwrap()
    );
    assert!(
        coach
            .claim_job("w3", now + Span::seconds(80), 60)
            .await
            .unwrap()
            .is_none(),
        "w1's late finish changed nothing: still w2's"
    );

    // Giving a job back: with forgiveness the attempt does not count; without it, it does. The checkpoint is kept.
    coach
        .retry_job(
            first.id,
            "w1",
            now + Span::seconds(200),
            "engine down",
            now + Span::seconds(95),
            true,
        )
        .await
        .unwrap();
    assert!(
        coach
            .claim_job("w3", now + Span::seconds(100), 60)
            .await
            .unwrap()
            .is_none(),
        "not due yet"
    );
    let again = coach
        .claim_job("w3", now + Span::seconds(200), 60)
        .await
        .unwrap()
        .expect("due now");
    assert_eq!(
        (again.id, again.attempts),
        (first.id, 1),
        "the forgiven attempt was not counted"
    );
    assert_eq!(again.checkpoint.as_deref(), Some("[1,2,3]"));
    coach
        .retry_job(
            first.id,
            "w3",
            now + Span::seconds(300),
            "boom",
            now + Span::seconds(201),
            false,
        )
        .await
        .unwrap();
    let third = coach
        .claim_job("w3", now + Span::seconds(300), 60)
        .await
        .unwrap()
        .expect("due again");
    assert_eq!(third.attempts, 2);

    // Done, and given up on.
    coach
        .finish_job(second.id, "w2", now + Span::seconds(301))
        .await
        .unwrap();
    coach
        .kill_job(first.id, "w3", "gave up", now + Span::seconds(301))
        .await
        .unwrap();
    assert!(
        coach
            .claim_job("w4", now + Span::days(1), 60)
            .await
            .unwrap()
            .is_none(),
        "nothing is left to do"
    );
    assert!(
        !coach
            .enqueue(&job("GAME", &good_game, 0, now, now))
            .await
            .unwrap(),
        "a game given up on is not queued again"
    );
    let stats = coach.queue_stats(now + Span::days(1)).await.unwrap();
    assert_eq!(stats.dead, before.dead + 1);
    assert_eq!(
        stats.running + stats.waiting + stats.retrying,
        before.running + before.waiting + before.retrying
    );

    // ---- results
    let done = analysis(
        "MATCH",
        &good_match,
        Some(&alice),
        Some(&bob),
        now - day,
        "DONE",
    );
    coach.save_analysis(&done).await.unwrap();
    assert_eq!(
        coach.load_analysis("MATCH", &good_match, V).await.unwrap(),
        Some(done.clone())
    );
    assert_eq!(
        coach
            .load_analysis("MATCH", &good_match, V + 1)
            .await
            .unwrap(),
        None,
        "another version is another result"
    );
    let mut deeper = done.clone();
    deeper.depth = 18;
    coach.save_analysis(&deeper).await.unwrap();
    coach.save_analysis(&deeper).await.unwrap();
    assert_eq!(
        coach
            .load_analysis("MATCH", &good_match, V)
            .await
            .unwrap()
            .unwrap()
            .depth,
        18,
        "saving again replaces, it does not add"
    );

    let skipped = analysis(
        "GAME",
        &good_game,
        None,
        Some(&alice),
        now - Span::hours(2),
        "SKIPPED",
    );
    coach.save_analysis(&skipped).await.unwrap();
    let back = coach
        .load_analysis("GAME", &good_game, V)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (
            back.status.as_str(),
            back.reason.as_deref(),
            back.evals.len()
        ),
        ("SKIPPED", Some("only 3 moves"), 0)
    );
    assert_eq!(back.white, None, "the computer has no name");

    assert_eq!(coach.discover(&q, 50).await.unwrap(), vec![]);
    assert_eq!(
        coach.count_waiting(&q, &alice).await.unwrap(),
        0,
        "both are analysed now"
    );
    let mine = coach.status_of(&q, &alice).await.unwrap();
    assert_eq!((mine.analysed, mine.skipped, mine.waiting), (1, 1, 0));
    assert_eq!(mine.last_analysed_at, Some(now - day));
    let his = coach.status_of(&q, &bob).await.unwrap();
    assert_eq!((his.analysed, his.skipped, his.waiting), (1, 0, 0));
    assert_eq!(
        coach.status_of(&q, &carol).await.unwrap(),
        CoachStatus::default(),
        "nobody else's games are in anybody's status"
    );

    // ---- findings
    use chess_server::coach::counters::{Category, Counter};
    use chess_server::coach::ports::Opponent;
    use chess_server::coach::summary::Phase;
    use chess_server::coach::{Classification, Finding, GameFeatures, Role, Tag, motifs::Motif};
    let mine_only =
        |ids: Vec<(String, String)>| ids.contains(&("MATCH".to_string(), good_match.clone()));
    assert!(
        mine_only(coach.unclassified(V, 1, u32::MAX).await.unwrap()),
        "an analysed game with no findings yet is waiting to be classified"
    );
    let skipped_listed = coach.unclassified(V, 1, u32::MAX).await.unwrap();
    assert!(
        !skipped_listed.contains(&("GAME".to_string(), good_game.clone())),
        "a skipped game has nothing to classify"
    );
    let finding = |ply: u32, tags: Vec<Tag>| Finding {
        ply,
        subject: alice.clone(),
        side: "WHITE".into(),
        uci: "g2g4".into(),
        san: "g4".into(),
        best_uci: Some("e2e4".into()),
        best_san: Some("e4".into()),
        phase: "OPENING".into(),
        grade: "Blunder".into(),
        cp_loss: 650,
        win_loss: 41.5,
        eval_before: 20,
        eval_after: -630,
        tags,
    };
    let tag = Tag {
        motif: Motif::Mate,
        role: Role::Allowed,
        score: 95,
        shown_by: "Qh4#".into(),
        squares: vec!["h4".into()],
        basis: vec!["the move checkmates".into()],
    };
    use chess_server::coach::style::{GameStyle, Score};
    let style = |who: &str, white: bool, result: Score| GameStyle {
        subject: who.to_string(),
        white,
        opponent: Opponent::Human,
        played_on: now - day,
        result: Some(result),
        moves: 6,
        accuracy: Some(81.5),
        avg_think_ms: if white { Some(2500) } else { None },
        best_eval: 350,
        worst_eval: -40,
        captures: 2,
        queens_off_ply: if white { Some(18) } else { None },
        castled_on_move: Some(4),
        sharp_moves: 2,
        sharp_failures: 1,
        quiet_moves: 4,
        quiet_failures: 0,
        first_san: Some("e4".into()),
        vs_san: if white { None } else { Some("d4".into()) },
    };
    let counter = |who: &str, category, phase, opportunities, failures, loss_sum| Counter {
        subject: who.to_string(),
        category,
        opponent: Opponent::Human,
        phase,
        opportunities,
        failures,
        loss_sum,
    };
    let mut c = Classification {
        source_kind: "MATCH".into(),
        source_id: good_match.clone(),
        version: V,
        classifier: 1,
        played_at: now - day,
        classified_at: now,
        features: Some(GameFeatures::default()),
        opponent: Opponent::Human,
        styles: vec![
            style(&alice, true, Score::Win),
            style(&bob, false, Score::Loss),
        ],
        findings: vec![finding(3, vec![tag.clone()]), finding(7, vec![])],
        counters: vec![
            counter(&alice, Category::Accuracy, Phase::Middlegame, 10, 3, 60.0),
            counter(
                &alice,
                Category::Missed(Motif::Fork),
                Phase::Endgame,
                2,
                1,
                30.0,
            ),
            counter(&bob, Category::Accuracy, Phase::Middlegame, 8, 1, 12.5),
            counter(
                &bob,
                Category::Missed(Motif::Fork),
                Phase::Endgame,
                1,
                0,
                0.0,
            ),
        ],
    };
    coach.save_classification(&c).await.unwrap();
    coach.save_classification(&c).await.unwrap();
    let back = coach
        .load_classification("MATCH", &good_match, V)
        .await
        .unwrap()
        .expect("saved");
    assert_eq!(
        back.findings, c.findings,
        "twice is the same as once, tags and all, in ply order"
    );
    // The list of lessons: analysed and classified games of the person, with only their own findings.
    if let Some(f) = c.findings.first() {
        let games = coach.lesson_games(&f.subject, V, 100).await.unwrap();
        let listed = games
            .iter()
            .find(|g| g.kind == "MATCH" && g.id == good_match)
            .expect("the classified match is listed");
        let theirs: Vec<u32> = c
            .findings
            .iter()
            .filter(|x| x.subject == f.subject)
            .map(|x| x.ply)
            .collect();
        let got: Vec<u32> = listed.moves.iter().map(|m| m.swing.ply).collect();
        assert_eq!(got, theirs);
        assert!(listed.white || listed.black);
        assert_eq!(listed.moves[0].san, f.san);
        assert!(
            coach
                .lesson_games("nobody", V, 100)
                .await
                .unwrap()
                .is_empty()
        );
        assert!(
            coach
                .lesson_games(&f.subject, V, 0)
                .await
                .unwrap()
                .is_empty()
        );
    } else {
        panic!("the classification under test has findings");
    }
    assert_eq!(
        (back.classifier, back.features),
        (1, Some(GameFeatures::default()))
    );
    assert_eq!(
        back.counters, c.counters,
        "counters are replaced, not added to, when a game is saved twice"
    );
    assert_eq!(back.opponent, Opponent::Human);
    assert_eq!(
        back.styles, c.styles,
        "style rows keep every field, twice saved is once"
    );
    let mine_style = coach
        .styles_of(&alice, V, now - Span::days(2))
        .await
        .unwrap();
    assert_eq!(
        mine_style,
        vec![style(&alice, true, Score::Win)],
        "only alice's"
    );
    assert!(coach.styles_of(&alice, V, now).await.unwrap().is_empty());
    assert!(
        coach
            .styles_of(&alice, V + 1, now - Span::days(2))
            .await
            .unwrap()
            .is_empty()
    );

    // ---- counters, read back for a person and for everyone else
    let since = now - Span::days(2);
    let mine = coach.counters_of(&alice, V, since).await.unwrap();
    assert_eq!(mine.len(), 2, "only alice's");
    assert_eq!(
        (
            mine[0].category,
            mine[0].opportunities,
            mine[0].failures,
            mine[0].played_on
        ),
        (Category::Accuracy, 10, 3, now - day)
    );
    assert!(
        coach.counters_of(&alice, V, now).await.unwrap().is_empty(),
        "a game before `since` is not counted"
    );
    assert!(
        coach
            .counters_of(&alice, V + 1, since)
            .await
            .unwrap()
            .is_empty()
    );
    let peers = coach.peer_totals(&alice, V, since, now, 5).await.unwrap();
    let accuracy = peers
        .iter()
        .find(|p| p.category == Category::Accuracy && p.phase == Phase::Middlegame)
        .expect("bob's accuracy");
    assert_eq!(
        (accuracy.people, accuracy.opportunities, accuracy.failures),
        (1, 8, 1)
    );
    assert!(
        !peers
            .iter()
            .any(|p| p.category == Category::Missed(Motif::Fork)),
        "bob had one chance there, under the minimum for being counted"
    );
    let with_all = coach.peer_totals(&alice, V, since, now, 1).await.unwrap();
    assert!(
        with_all
            .iter()
            .any(|p| p.category == Category::Missed(Motif::Fork))
    );
    assert!(
        coach
            .peer_totals(&alice, V, since, now - Span::days(2), 1)
            .await
            .unwrap()
            .is_empty(),
        "nothing after `until` is counted"
    );

    // ---- examples of a weakness
    let all = coach
        .examples(&alice, Category::Accuracy, Opponent::Human, V, since, 10)
        .await
        .unwrap();
    assert_eq!(all.iter().map(|e| e.ply).collect::<Vec<_>>(), vec![3, 7]);
    assert_eq!((all[0].san.as_str(), all[0].cp_loss), ("g4", 650));
    let allowed = coach
        .examples(
            &alice,
            Category::Allowed(Motif::Mate),
            Opponent::Human,
            V,
            since,
            10,
        )
        .await
        .unwrap();
    assert_eq!(allowed.iter().map(|e| e.ply).collect::<Vec<_>>(), vec![3]);
    for none in [
        Category::Missed(Motif::Mate),
        Category::ConvertAdvantage,
        Category::HoldDefence,
    ] {
        assert!(
            coach
                .examples(&alice, none, Opponent::Human, V, since, 10)
                .await
                .unwrap()
                .is_empty(),
            "{none:?}"
        );
    }
    assert!(
        coach
            .examples(&alice, Category::Accuracy, Opponent::BotEasy, V, since, 10)
            .await
            .unwrap()
            .is_empty(),
        "another kind of opponent"
    );
    assert_eq!(
        coach
            .examples(&alice, Category::Accuracy, Opponent::Human, V, since, 1)
            .await
            .unwrap()
            .len(),
        1
    );
    assert!(
        coach
            .load_classification("MATCH", &good_match, V + 1)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        !mine_only(coach.unclassified(V, 1, u32::MAX).await.unwrap()),
        "classified with the current rules"
    );
    assert!(
        mine_only(coach.unclassified(V, 2, u32::MAX).await.unwrap()),
        "newer rules classify it again"
    );
    c.classifier = 2;
    c.findings = vec![finding(3, vec![])];
    c.counters.truncate(1);
    c.styles.truncate(1);
    coach.save_classification(&c).await.unwrap();
    let back = coach
        .load_classification("MATCH", &good_match, V)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (back.classifier, back.findings.len()),
        (2, 1),
        "the old findings were replaced, not added to"
    );
    assert_eq!(back.counters.len(), 1, "and so were the counters");
    assert_eq!(back.styles.len(), 1, "and the style rows");
    assert!(back.findings[0].tags.is_empty(), "and so were their tags");

    // ---- imported games
    let imp = |id: &str, owner: &str, print: &str, at: NaiveDateTime| ImportedGame {
        id: id.into(),
        subject: owner.into(),
        white: true,
        white_name: "Me".into(),
        black_name: "Them".into(),
        start_fen: START.into(),
        moves: moves(12, None).into_iter().map(|m| m.uci).collect(),
        result: chess_core::Outcome::Draw,
        played_at: at,
        imported_at: now,
        fingerprint: print.into(),
    };
    let (i1, i2, i_old) = (unique("i"), unique("i"), unique("i"));
    let (p1, p2, p3) = (unique("p"), unique("p"), unique("p"));
    let mine = |l: Vec<ImportInfo>, ids: &[&String]| {
        l.into_iter()
            .filter(|i| ids.contains(&&i.id))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        coach
            .save_import(&imp(&i1, &carol, &p1, now - Span::days(2)), 5)
            .await
            .unwrap(),
        ImportSaved::Saved
    );
    assert_eq!(
        coach
            .save_import(&imp(&unique("i"), &carol, &p1, now - Span::days(2)), 5)
            .await
            .unwrap(),
        ImportSaved::Duplicate,
        "the same game twice"
    );
    assert_eq!(
        coach
            .save_import(&imp(&unique("i"), &alice, &p1, now - Span::days(2)), 5)
            .await
            .unwrap(),
        ImportSaved::Saved,
        "another person may keep the same game"
    );
    assert_eq!(
        coach
            .save_import(&imp(&i2, &carol, &p2, now - Span::days(1)), 5)
            .await
            .unwrap(),
        ImportSaved::Saved
    );
    assert_eq!(
        coach
            .save_import(&imp(&i_old, &carol, &p3, now - Span::days(60)), 3)
            .await
            .unwrap(),
        ImportSaved::Saved,
        "an older game is kept, for 90 days"
    );
    assert_eq!(
        coach
            .save_import(&imp(&unique("i"), &carol, &unique("p"), now), 3)
            .await
            .unwrap(),
        ImportSaved::QuotaFull,
        "three kept, three allowed"
    );

    let listed = coach.list_imports(&carol, V, 50).await.unwrap();
    assert_eq!(
        listed.iter().map(|i| i.id.as_str()).collect::<Vec<_>>(),
        vec![i2.as_str(), i1.as_str(), i_old.as_str()],
        "newest first, and only Carol's"
    );
    assert!(
        listed
            .iter()
            .all(|i| i.status == "WAITING" && i.plies == 12)
    );
    assert_eq!(coach.list_imports(&carol, V, 2).await.unwrap().len(), 2);

    // Imported games within 90 days are waiting, but never for anyone but their owner.
    let found = coach.discover(&q, 100).await.unwrap();
    let kinds: Vec<&str> = found
        .iter()
        .filter(|g| g.kind == "IMPORTED" && [&i1, &i2, &i_old].contains(&&g.id))
        .map(|g| g.id.as_str())
        .collect();
    assert_eq!(kinds, vec![i2.as_str(), i1.as_str(), i_old.as_str()]);
    assert_eq!(
        coach.count_waiting(&q, &carol).await.unwrap(),
        3,
        "Carol played no other game"
    );
    let narrow = Discovery {
        import_window_days: 30,
        ..q
    };
    assert_eq!(
        coach.count_waiting(&narrow, &carol).await.unwrap(),
        2,
        "the import window is its own"
    );

    let src = coach.load_source("IMPORTED", &i1).await.unwrap().unwrap();
    assert_eq!(src.opponent, Opponent::Imported);
    assert_eq!(src.white.as_deref(), Some(carol.as_str()));
    assert!(src.black.is_none(), "the opponent is not a person here");
    assert_eq!(src.moves.len(), 12);
    assert!(src.moves.iter().all(|m| m.think_ms.is_none()));
    assert_eq!(src.result, Some(chess_core::Outcome::Draw));

    // Analysing one takes it off the waiting list and shows in the listing.
    let ana = analysis(
        "IMPORTED",
        &i1,
        Some(&carol),
        None,
        now - Span::days(2),
        "DONE",
    );
    coach.save_analysis(&ana).await.unwrap();
    assert_eq!(coach.count_waiting(&q, &carol).await.unwrap(), 2);
    let l = mine(coach.list_imports(&carol, V, 50).await.unwrap(), &[&i1]);
    assert_eq!(l[0].status, "ANALYSED");
    let mut ic = c.clone();
    ic.source_kind = "IMPORTED".into();
    ic.source_id = i1.clone();
    ic.opponent = Opponent::Imported;
    ic.played_at = now - Span::days(2);
    ic.features = Some(GameFeatures::default());
    ic.styles = vec![style(&carol, true, Score::Draw)];
    ic.counters = vec![Counter {
        opponent: Opponent::Imported,
        ..counter(&carol, Category::Accuracy, Phase::Middlegame, 10, 2, 50.0)
    }];
    ic.findings = vec![finding(3, vec![])];
    coach.save_classification(&ic).await.unwrap();
    let rows = coach
        .counters_of(&carol, V, now - Span::days(90))
        .await
        .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].opponent, Opponent::Imported);

    // Deleting removes the game and everything derived from it, and only for its owner.
    assert!(
        !coach.delete_import(&alice, &i1).await.unwrap(),
        "not Alice's"
    );
    assert!(coach.load_source("IMPORTED", &i1).await.unwrap().is_some());
    assert!(coach.delete_import(&carol, &i1).await.unwrap());
    assert!(
        !coach.delete_import(&carol, &i1).await.unwrap(),
        "already gone"
    );
    assert!(coach.load_source("IMPORTED", &i1).await.unwrap().is_none());
    assert!(
        coach
            .load_analysis("IMPORTED", &i1, V)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        coach
            .load_classification("IMPORTED", &i1, V)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        coach
            .counters_of(&carol, V, now - Span::days(90))
            .await
            .unwrap()
            .is_empty()
    );
    // A worker that was still busy with it must not bring it back.
    coach.save_analysis(&ana).await.unwrap();
    coach.save_classification(&ic).await.unwrap();
    assert!(
        coach
            .load_analysis("IMPORTED", &i1, V)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        coach
            .load_classification("IMPORTED", &i1, V)
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(
        coach
            .save_import(&imp(&unique("i"), &carol, &p1, now), 3)
            .await
            .unwrap(),
        ImportSaved::Saved,
        "a deleted game can be imported again, and frees its place"
    );
    for owner in [&carol, &alice] {
        for i in coach.list_imports(owner, V, 100).await.unwrap() {
            coach.delete_import(owner, &i.id).await.unwrap();
        }
    }

    // ---- training plans
    use chess_server::coach::plan::{Focus, Item, Kind, Mark, Plan, Rate};
    let week = |n: i64| NaiveDate::from_ymd_opt(2200, 1, 6).unwrap() + Span::days(7 * n);
    let plan_for = |owner: &str, n: i64| Plan {
        id: uuid::Uuid::new_v4().to_string(),
        subject: owner.into(),
        week_start: week(n),
        created_at: now,
        generator: "rules-1".into(),
        focus: vec![Focus {
            category: "MISSED_FORK".into(),
            opponent: "HUMAN".into(),
            phase: Some("ENDGAME".into()),
            state: "PERSISTENT".into(),
            impact: 4.5,
            before: Rate::of(18, 60),
            review_first: n % 2 == 1,
            maintenance: false,
        }],
        notes: vec!["a note".into()],
        items: [Kind::Puzzles, Kind::Review, Kind::Play]
            .into_iter()
            .enumerate()
            .map(|(k, kind)| Item {
                id: uuid::Uuid::new_v4().to_string(),
                focus: 0,
                position: k as u32,
                kind,
                target: 3,
                done_at: None,
                skipped_at: None,
            })
            .collect(),
    };
    let p0 = plan_for(&alice, 0);
    assert!(coach.save_plan(&p0).await.unwrap());
    assert!(
        !coach.save_plan(&plan_for(&alice, 0)).await.unwrap(),
        "one plan a week"
    );
    assert!(
        coach.save_plan(&plan_for(&bob, 0)).await.unwrap(),
        "for each person"
    );
    let p1 = plan_for(&alice, 1);
    let p2 = plan_for(&alice, 2);
    assert!(coach.save_plan(&p1).await.unwrap() && coach.save_plan(&p2).await.unwrap());

    let back = coach.plan_of(&alice, week(0)).await.unwrap().unwrap();
    assert_eq!(back.id, p0.id, "the second try changed nothing");
    assert_eq!(
        back.focus, p0.focus,
        "the focus survives storage, interval and all"
    );
    assert_eq!(back.notes, p0.notes);
    assert_eq!(back.items, p0.items, "items come back in their order");
    assert_eq!(back.week_start, week(0));
    assert!(coach.plan_of(&carol, week(0)).await.unwrap().is_none());
    assert!(coach.plan_of(&alice, week(9)).await.unwrap().is_none());

    let earlier = coach.plans_before(&alice, week(2), 10).await.unwrap();
    assert_eq!(
        earlier.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(),
        vec![p1.id.as_str(), p0.id.as_str()],
        "weeks before this one, the latest first"
    );
    assert_eq!(
        coach.plans_before(&alice, week(2), 1).await.unwrap().len(),
        1
    );
    assert!(
        coach
            .plans_before(&alice, week(0), 10)
            .await
            .unwrap()
            .is_empty()
    );

    // Marking: done, skipped, and back; only by the person it belongs to.
    let review = &p0.items[1].id;
    assert_eq!(
        coach.item_kind(&alice, review).await.unwrap(),
        Some(Kind::Review)
    );
    assert_eq!(
        coach.item_kind(&bob, review).await.unwrap(),
        None,
        "not Bob's"
    );
    assert!(
        !coach
            .mark_item(&bob, review, Mark::Done, now)
            .await
            .unwrap(),
        "not Bob's"
    );
    assert!(
        !coach
            .mark_item(&alice, "no-such-item", Mark::Done, now)
            .await
            .unwrap()
    );
    assert!(
        coach
            .mark_item(&alice, review, Mark::Done, now)
            .await
            .unwrap()
    );
    let later = now + Span::hours(1);
    assert!(
        coach
            .mark_item(&alice, review, Mark::Done, later)
            .await
            .unwrap()
    );
    let item = coach.plan_of(&alice, week(0)).await.unwrap().unwrap().items[1].clone();
    assert_eq!(
        item.done_at,
        Some(now),
        "marked again, it keeps the first time"
    );
    assert!(item.skipped_at.is_none());
    assert!(
        coach
            .mark_item(&alice, review, Mark::Skip, later)
            .await
            .unwrap()
    );
    let item = coach.plan_of(&alice, week(0)).await.unwrap().unwrap().items[1].clone();
    assert_eq!((item.done_at, item.skipped_at), (None, Some(later)));
    let untouched = coach.plan_of(&bob, week(0)).await.unwrap().unwrap();
    assert!(
        untouched
            .items
            .iter()
            .all(|i| i.done_at.is_none() && i.skipped_at.is_none())
    );
    drain(&*coach).await;
}

#[tokio::test]
async fn the_memory_store_keeps_the_coach_contract() {
    let store = Arc::new(MemoryStore::new());
    everything(store.clone(), store).await;
}

#[tokio::test]
async fn the_mysql_store_keeps_the_coach_contract() {
    if let Some(store) = mysql().await {
        everything(store.clone(), store).await;
    }
}
