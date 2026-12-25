//! Plays random games and prints, for every position visited, everything the rules layer says about it.
//! The same facts are produced from the same FENs by the Java implementation, and the two outputs are diffed
//! (see `scripts/compare_with_java.sh`). Any difference between the two rule engines shows up there.
//!
//! Usage: `cargo run --release --example dump_facts -- <games> <seed>`

use chess_core::{
    Castling, Color, Outcome, PiecePlacement, PieceType, Position, SetupSpec, Termination,
};

/// A small, dependency-free pseudo random generator (xorshift64*). Only needs to be repeatable.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

fn outcome_name(o: Outcome) -> &'static str {
    match o {
        Outcome::WhiteWin => "WHITE_WIN",
        Outcome::BlackWin => "BLACK_WIN",
        Outcome::Draw => "DRAW",
    }
}

fn termination_name(t: Termination) -> &'static str {
    match t {
        Termination::Checkmate => "CHECKMATE",
        Termination::Stalemate => "STALEMATE",
        Termination::InsufficientMaterial => "INSUFFICIENT_MATERIAL",
        Termination::SeventyFiveMoveRule => "SEVENTY_FIVE_MOVE_RULE",
        Termination::Resignation => "RESIGNATION",
        // Only a match produces these, never the rules, so the comparison with Java never meets them.
        Termination::Timeout => "TIMEOUT",
        Termination::Agreement => "AGREEMENT",
        Termination::Abandonment => "ABANDONMENT",
    }
}

/// One line of facts. Tab separated. Illegal positions only list why.
fn facts(fen: &str) -> String {
    let p = Position::from_fen(fen).expect("the generator only writes valid FEN");
    if !p.is_legal() {
        return format!("{fen}\tILLEGAL\t{}", p.legality_problems().join(" | "));
    }
    let moves = p.legal_moves().unwrap();
    let mut sans = Vec::new();
    let mut afters = Vec::new();
    for m in moves {
        let o = p.play(m).unwrap();
        sans.push(o.san);
        afters.push(o.after.fen());
    }
    let check = p.check_square().unwrap().unwrap_or_else(|| "-".into());
    let result = p.result().map_or("-".to_string(), |r| {
        format!("{}:{}", outcome_name(r.outcome), termination_name(r.reason))
    });
    format!(
        "{fen}\tLEGAL\t{}\t{}\t{}\t{check}\t{result}",
        moves.join(","),
        sans.join(","),
        afters.join(";")
    )
}

/// Illegal and odd positions made from a real one: flip the side to move, remove a piece, push a pawn to a back rank.
fn mutations(p: &Position, rng: &mut Rng) -> Vec<String> {
    let mut out = Vec::new();
    let flipped = if p.turn() == Color::White {
        Color::Black
    } else {
        Color::White
    };
    let rebuild = |pieces: Vec<PiecePlacement>, turn: Color| {
        Position::from_setup(&SetupSpec {
            pieces,
            side_to_move: turn,
            castling: Castling::NONE,
            en_passant: None,
        })
        .unwrap()
        .fen()
    };
    let pieces = p.pieces();
    out.push(rebuild(pieces.clone(), flipped));
    if !pieces.is_empty() {
        let mut fewer = pieces.clone();
        fewer.remove(rng.below(fewer.len()));
        out.push(rebuild(fewer, p.turn()));
        let mut pushed = pieces.clone();
        if let Some(i) = pushed.iter().position(|x| x.kind == PieceType::Pawn) {
            let file = &pushed[i].square[..1];
            let target = format!("{file}{}", if rng.below(2) == 0 { 8 } else { 1 });
            if !pushed.iter().any(|x| x.square == target) {
                pushed[i].square = target;
                out.push(rebuild(pushed, p.turn()));
            }
        }
    }
    out
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    // `--fens <file>`: print the facts for each FEN in the file instead of playing random games.
    if args.get(1).map(String::as_str) == Some("--fens") {
        let text = std::fs::read_to_string(&args[2]).expect("a readable FEN list");
        for fen in text
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty() && !l.starts_with('#'))
        {
            println!("{}", facts(fen));
        }
        return;
    }
    let games: usize = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(100);
    let seed: u64 = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(1);
    let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);

    let mut index = 0usize;
    for _ in 0..games {
        let mut p = Position::start();
        for _ply in 0..220 {
            let fen = p.fen();
            println!("{}", facts(&fen));
            index += 1;
            if index.is_multiple_of(5) {
                for m in mutations(&p, &mut rng) {
                    println!("{}", facts(&m));
                }
            }
            let moves = p.legal_moves().unwrap();
            if moves.is_empty() || p.result().is_some() {
                break;
            }
            let choice = moves[rng.below(moves.len())].clone();
            p = p.play(&choice).unwrap().after;
        }
    }
}
