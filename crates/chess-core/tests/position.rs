//! Behaviour ported one-to-one from the Java `PositionTest`. If the two implementations ever disagree, this file is
//! where it shows.

use chess_core::{
    Castling, ChessError, Color, EMPTY_FEN, GameResult, Outcome, PiecePlacement, PieceType,
    Position, START_FEN, SetupSpec, Termination,
};

fn pos(fen: &str) -> Position {
    Position::from_fen(fen).unwrap_or_else(|e| panic!("{fen}: {e}"))
}

fn placement(square: &str, color: Color, kind: PieceType) -> PiecePlacement {
    PiecePlacement {
        square: square.to_string(),
        color,
        kind,
    }
}

fn legal(p: &Position) -> Vec<String> {
    p.legal_moves().expect("a legal position").to_vec()
}

fn one_problem(p: &Position) -> String {
    let problems = p.legality_problems();
    assert_eq!(
        problems.len(),
        1,
        "expected exactly one problem, got {problems:?}"
    );
    problems[0].clone()
}

// ---------------------------------------------------------------------- rules

#[test]
fn scholars_mate_is_checkmate_and_white_wins() {
    let mut p = Position::start();
    for uci in ["e2e4", "e7e5", "d1h5", "b8c6", "f1c4", "g8f6"] {
        assert!(p.result().is_none(), "game continues after {uci}");
        p = p.play(uci).unwrap().after;
    }
    let mate = p.play("h5f7").unwrap();
    assert_eq!(mate.san, "Qxf7#");
    let end = mate.after;
    assert!(end.is_check().unwrap());
    assert!(legal(&end).is_empty());
    assert_eq!(
        end.result(),
        Some(GameResult {
            outcome: Outcome::WhiteWin,
            reason: Termination::Checkmate
        })
    );
    assert_eq!(end.check_square().unwrap().as_deref(), Some("e8"));
}

#[test]
fn fools_mate_is_a_black_win() {
    let p = Position::start()
        .play_all(&["f2f3", "e7e5", "g2g4", "d8h4"])
        .unwrap();
    assert_eq!(p.result().unwrap().outcome, Outcome::BlackWin);
}

#[test]
fn start_position_has_twenty_legal_moves_and_round_trips_fen() {
    let p = Position::start();
    let moves = legal(&p);
    assert_eq!(moves.len(), 20);
    assert!(moves.contains(&"e2e4".to_string()) && moves.contains(&"g1f3".to_string()));
    assert_eq!(p.fen(), START_FEN);
    assert_eq!(pos(&p.fen()), p);
}

#[test]
fn every_move_is_available_as_fen_uci_and_san() {
    let o = Position::start().play("g1f3").unwrap();
    assert_eq!(o.uci, "g1f3");
    assert_eq!(o.san, "Nf3");
    assert_eq!(
        o.after.fen(),
        "rnbqkbnr/pppppppp/8/8/8/5N2/PPPPPPPP/RNBQKB1R b KQkq - 1 1"
    );
}

#[test]
fn castling_both_ways_comes_from_the_library() {
    let p = pos("r3k2r/8/8/8/8/8/8/R3K2R w KQkq - 0 1");
    let moves = legal(&p);
    assert!(moves.contains(&"e1g1".to_string()) && moves.contains(&"e1c1".to_string()));
    let short = p.play("e1g1").unwrap();
    assert_eq!(short.san, "O-O");
    assert_eq!(short.after.fen(), "r3k2r/8/8/8/8/8/8/R4RK1 b kq - 1 1");
    assert_eq!(p.play("e1c1").unwrap().san, "O-O-O");
}

#[test]
fn cannot_castle_through_check() {
    let p = pos("4k3/8/8/8/8/8/5r2/R3K2R w KQ - 0 1");
    assert!(!legal(&p).contains(&"e1g1".to_string()));
}

#[test]
fn en_passant_capture_is_generated() {
    let p = pos("4k3/8/8/8/3Pp3/8/8/4K3 b - d3 0 1");
    assert!(legal(&p).contains(&"e4d3".to_string()));
    let o = p.play("e4d3").unwrap();
    assert_eq!(o.san, "exd3");
    assert!(o.after.fen().starts_with("4k3/8/8/8/8/3p4/8/4K3"));
}

#[test]
fn double_push_sets_the_en_passant_square() {
    let p = Position::start().play("e2e4").unwrap().after;
    assert_eq!(p.en_passant_square(), Some("e3"));
}

#[test]
fn en_passant_that_would_expose_the_king_is_not_legal() {
    // The white king on a5 and the black rook on h5 share rank 5; b5xc6 e.p. would remove both pawns.
    let p = pos("4k3/8/8/KPp4r/8/8/8/8 w - c6 0 1");
    assert!(p.is_legal());
    assert!(!legal(&p).contains(&"b5c6".to_string()));
}

#[test]
fn promotion_offers_four_pieces_and_writes_san() {
    let p = pos("4k3/P7/8/8/8/8/8/4K3 w - - 0 1");
    let moves = legal(&p);
    for m in ["a7a8q", "a7a8r", "a7a8b", "a7a8n"] {
        assert!(moves.contains(&m.to_string()), "missing {m}");
    }
    assert!(!moves.contains(&"a7a8".to_string()));
    assert_eq!(p.play("a7a8q").unwrap().san, "a8=Q+");
    assert_eq!(p.play("a7a8n").unwrap().san, "a8=N");
    assert!(p.play("a7a8q").unwrap().after.fen().starts_with("Q3k3/"));
}

#[test]
fn pinned_piece_cannot_move() {
    let p = pos("4r2k/8/8/8/8/8/4B3/4K3 w - - 0 1");
    let moves = legal(&p);
    assert!(!moves.iter().any(|m| m.starts_with("e2")));
    assert!(moves.contains(&"e1d1".to_string()));
}

#[test]
fn stalemate_is_a_draw() {
    let p = pos("7k/5Q2/6K1/8/8/8/8/8 b - - 0 1");
    assert!(!p.is_check().unwrap());
    assert_eq!(p.result(), Some(GameResult::draw(Termination::Stalemate)));
}

#[test]
fn bare_kings_are_insufficient_material() {
    let p = pos("4k3/8/8/8/8/8/8/4K3 w - - 0 1");
    assert_eq!(
        p.result(),
        Some(GameResult::draw(Termination::InsufficientMaterial))
    );
    assert_eq!(pos("4k3/8/8/8/8/8/8/3QK3 w - - 0 1").result(), None);
}

#[test]
fn seventy_five_move_rule_is_a_draw() {
    let p = pos("4k3/8/8/8/8/8/8/R3K3 w - - 150 90");
    assert_eq!(
        p.result(),
        Some(GameResult::draw(Termination::SeventyFiveMoveRule))
    );
    assert_eq!(pos("4k3/8/8/8/8/8/8/R3K3 w - - 149 90").result(), None);
}

#[test]
fn illegal_move_carries_the_legal_moves() {
    let p = Position::start();
    match p.play("e2e5") {
        Err(ChessError::IllegalMove {
            legal_moves,
            message,
            ..
        }) => {
            assert_eq!(legal_moves.len(), 20);
            assert_eq!(message, "The move e2e5 is not legal in this position.");
        }
        other => panic!("expected IllegalMove, got {other:?}"),
    }
    match p.play("nonsense") {
        Err(ChessError::IllegalMove { message, .. }) => {
            assert_eq!(
                message,
                "'nonsense' is not a UCI move such as e2e4 or e7e8q."
            );
        }
        other => panic!("expected IllegalMove, got {other:?}"),
    }
    assert!(matches!(p.play(""), Err(ChessError::IllegalMove { .. })));
}

#[test]
fn uci_is_case_and_space_tolerant() {
    assert_eq!(Position::start().play("  E2E4 ").unwrap().uci, "e2e4");
}

#[test]
fn san_line_stops_at_the_first_bad_move() {
    assert_eq!(
        Position::start().san_line(&["e2e4", "e7e5", "g1f3", "e5e4x", "b8c6"]),
        ["e4", "e5", "Nf3"]
    );
    assert_eq!(
        Position::start().san_line(&["e2e4", "e7e5", "e4e5"]),
        ["e4", "e5"]
    );
}

// ---------------------------------------------------------------------- legality of a position

#[test]
fn white_pawn_on_e2_and_black_king_on_e8_is_stored_but_not_legal() {
    let p = pos("4k3/8/8/8/8/8/4P3/8 b - - 0 1");
    assert_eq!(p.fen(), "4k3/8/8/8/8/8/4P3/8 b - - 0 1");
    assert!(
        p.legality_problems()
            .iter()
            .any(|s| s.contains("White needs exactly one king"))
    );
    assert!(matches!(
        p.legal_moves(),
        Err(ChessError::IllegalPosition { .. })
    ));
    assert_eq!(p.result(), None);
}

#[test]
fn two_white_kings_are_reported() {
    let p = pos("4k3/8/8/8/8/8/8/K3K3 w - - 0 1");
    assert!(one_problem(&p).contains("White needs exactly one king but has 2"));
}

#[test]
fn pawns_on_the_back_ranks_are_reported() {
    let p = pos("P3k3/8/8/8/8/8/8/p3K3 w - - 0 1");
    let reason = one_problem(&p);
    assert!(reason.contains("a8") && reason.contains("a1"), "{reason}");
}

#[test]
fn side_not_to_move_cannot_be_in_check() {
    // Black king on e8 is attacked by the rook on e1 and it is White's turn.
    let p = pos("4k3/8/8/8/8/8/8/K3R3 w - - 0 1");
    assert!(one_problem(&p).contains("Black is in check"));
    assert!(pos("4k3/8/8/8/8/8/8/K3R3 b - - 0 1").is_legal());
}

#[test]
fn castling_rights_must_match_king_and_rook_squares() {
    let p = pos("r3k3/8/8/8/8/8/8/R3K2R w KQkq - 0 1");
    assert!(one_problem(&p).contains("Castling right k"));
    assert_eq!(
        pos("4k3/8/8/8/8/8/8/R2K3R w KQ - 0 1")
            .legality_problems()
            .len(),
        2
    );
}

#[test]
fn en_passant_square_must_be_a_real_target() {
    assert!(pos("4k3/8/8/8/3Pp3/8/8/4K3 b - d3 0 1").is_legal());
    // wrong rank for the side to move
    assert!(one_problem(&pos("4k3/8/8/8/3Pp3/8/8/4K3 b - d6 0 1")).contains("rank 3"));
    // no pawn that could just have moved
    assert!(one_problem(&pos("4k3/8/8/8/8/8/8/4K3 w - e6 0 1")).contains("no black pawn on e5"));
}

#[test]
fn several_reasons_are_all_listed() {
    assert_eq!(pos(EMPTY_FEN).legality_problems().len(), 2);
}

#[test]
fn the_illegal_position_error_lists_every_reason() {
    let message = pos(EMPTY_FEN).legal_moves().unwrap_err().to_string();
    assert_eq!(
        message,
        "The position is not legal: White needs exactly one king but has 0. Black needs exactly one king but has 0."
    );
}

#[test]
fn malformed_fen_is_rejected() {
    for bad in [
        "",
        "hello",
        "8/8/8/8/8/8/8 w - - 0 1",
        "9/8/8/8/8/8/8/8 w - - 0 1",
        "8/8/8/8/8/8/8/8 x - - 0 1",
        "8/8/8/8/8/8/8/8 w KK - 0 1",
        "8/8/8/8/8/8/8/8 w - z9 0 1",
        "7/8/8/8/8/8/8/8 w - - 0 1",
        "xx/8/8/8/8/8/8/8 w - - 0 1",
    ] {
        assert!(
            matches!(Position::from_fen(bad), Err(ChessError::InvalidFen(_))),
            "should be rejected: {bad:?}"
        );
    }
}

#[test]
fn fen_with_four_fields_gets_default_counters() {
    assert_eq!(
        pos("4k3/8/8/8/8/8/8/4K3 w - -").fen(),
        "4k3/8/8/8/8/8/8/4K3 w - - 0 1"
    );
}

// ---------------------------------------------------------------------- setup

#[test]
fn setup_builds_the_same_fen_a_writer_would_expect() {
    let spec = SetupSpec {
        pieces: vec![
            placement("e2", Color::White, PieceType::Pawn),
            placement("e8", Color::Black, PieceType::King),
        ],
        side_to_move: Color::Black,
        castling: Castling::NONE,
        en_passant: None,
    };
    assert_eq!(
        Position::from_setup(&spec).unwrap().fen(),
        "4k3/8/8/8/8/8/4P3/8 b - - 0 1"
    );
}

#[test]
fn setup_writes_castling_in_kqkq_order_and_en_passant() {
    let spec = SetupSpec {
        pieces: vec![
            placement("e1", Color::White, PieceType::King),
            placement("h1", Color::White, PieceType::Rook),
            placement("e8", Color::Black, PieceType::King),
            placement("a8", Color::Black, PieceType::Rook),
            placement("d4", Color::White, PieceType::Pawn),
            placement("e4", Color::Black, PieceType::Pawn),
        ],
        side_to_move: Color::Black,
        castling: Castling {
            white_king_side: true,
            white_queen_side: false,
            black_king_side: false,
            black_queen_side: true,
        },
        en_passant: Some("d3".into()),
    };
    let p = Position::from_setup(&spec).unwrap();
    assert_eq!(p.fen(), "r3k3/8/8/8/3Pp3/8/8/4K2R b Kq d3 0 1");
    assert!(p.is_legal());
}

#[test]
fn setup_rejects_bad_squares_and_duplicates() {
    let base = |pieces: Vec<PiecePlacement>, ep: Option<&str>| SetupSpec {
        pieces,
        side_to_move: Color::White,
        castling: Castling::NONE,
        en_passant: ep.map(String::from),
    };
    assert!(matches!(
        Position::from_setup(&base(
            vec![placement("i9", Color::White, PieceType::King)],
            None
        )),
        Err(ChessError::InvalidSetup(_))
    ));
    assert!(matches!(
        Position::from_setup(&base(
            vec![
                placement("e1", Color::White, PieceType::King),
                placement("e1", Color::Black, PieceType::King)
            ],
            None
        )),
        Err(ChessError::InvalidSetup(_))
    ));
    assert!(matches!(
        Position::from_setup(&base(vec![], Some("e9"))),
        Err(ChessError::InvalidSetup(_))
    ));
}

#[test]
fn setup_treats_a_blank_or_dash_en_passant_as_none() {
    for ep in ["", " ", "-"] {
        let spec = SetupSpec {
            pieces: vec![],
            side_to_move: Color::White,
            castling: Castling::NONE,
            en_passant: Some(ep.into()),
        };
        assert_eq!(
            Position::from_setup(&spec).unwrap().en_passant_square(),
            None
        );
    }
}

#[test]
fn piece_type_symbols_parse() {
    assert_eq!(PieceType::from_symbol("n").unwrap(), PieceType::Knight);
    assert_eq!(PieceType::from_symbol("Q").unwrap(), PieceType::Queen);
    assert!(matches!(
        PieceType::from_symbol("x"),
        Err(ChessError::InvalidSetup(_))
    ));
    assert!(matches!(
        PieceType::from_symbol("kk"),
        Err(ChessError::InvalidSetup(_))
    ));
}

#[test]
fn pieces_lists_the_board_a1_first() {
    let pieces = pos("4k3/8/8/8/8/8/8/R3K3 w - - 0 1").pieces();
    let squares: Vec<_> = pieces.iter().map(|p| p.square.as_str()).collect();
    assert_eq!(squares, ["a1", "e1", "e8"]);
    assert_eq!(pieces[0].kind, PieceType::Rook);
    assert_eq!(pieces[0].color, Color::White);
}

// ---------------------------------------------------------------------- mating material (used when a clock runs out)

#[test]
fn mating_material_is_about_what_a_side_could_mate_with() {
    let can_mate = |fen: &str, color: Color| pos(fen).has_mating_material(color).unwrap();
    // a queen, a rook or a pawn can always become mate; bare king, lone knight or lone bishop cannot
    assert!(can_mate("4k3/8/8/8/8/8/8/3QK3 w - - 0 1", Color::White));
    assert!(can_mate("4k3/8/8/8/8/8/P7/4K3 w - - 0 1", Color::White));
    assert!(!can_mate("4k3/8/8/8/8/8/8/4K3 w - - 0 1", Color::White));
    assert!(!can_mate("4k3/8/8/8/8/8/8/1N2K3 w - - 0 1", Color::White));
    assert!(!can_mate("4k3/8/8/8/8/8/8/2B1K3 w - - 0 1", Color::White));
    // two knights cannot force mate, but a mate is possible if the other side blunders, so they count
    assert!(can_mate("4k3/8/8/8/8/8/8/1NN1K3 w - - 0 1", Color::White));
    // it is per side: White has a queen, Black has only a king
    assert!(!can_mate("4k3/8/8/8/8/8/8/3QK3 w - - 0 1", Color::Black));
}

#[test]
fn san_text_is_read_back_to_the_uci_move_it_names() {
    let p = Position::start();
    assert_eq!(p.uci_from_san("e4").unwrap(), "e2e4");
    assert_eq!(p.uci_from_san("Nf3").unwrap(), "g1f3");
    assert_eq!(
        p.uci_from_san("Nf3+").unwrap(),
        "g1f3",
        "a check mark is only decoration"
    );
    assert!(p.uci_from_san("Nf6").is_err(), "not legal for White");
    assert!(
        p.uci_from_san("e5").is_err(),
        "no pawn reaches e5 in one move"
    );
    assert!(p.uci_from_san("hello").is_err());
    assert!(p.uci_from_san("").is_err());
    let castle = pos("r3k2r/8/8/8/8/8/8/R3K2R w KQkq - 0 1");
    assert_eq!(castle.uci_from_san("O-O").unwrap(), "e1g1");
    assert_eq!(castle.uci_from_san("O-O-O").unwrap(), "e1c1");
    let promo = pos("8/P6k/8/8/8/8/8/K7 w - - 0 1");
    assert_eq!(promo.uci_from_san("a8=Q").unwrap(), "a7a8q");
    // Two knights that can both reach d2: the short form is ambiguous and is refused, not guessed.
    let two = pos("4k3/8/8/8/8/5N2/8/1N2K3 w - - 0 1");
    assert!(two.uci_from_san("Nd2").is_err());
    assert_eq!(two.uci_from_san("Nbd2").unwrap(), "b1d2");
}
