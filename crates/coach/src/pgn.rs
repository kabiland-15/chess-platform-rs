//! Reading games a person brings from elsewhere (a PGN file) into something the coach can analyse, and refusing everything else.
//!
//! This is the one place the coach reads text a person typed or uploaded, so it is deliberately plain and strict:
//!
//! * **Bounded.** Every limit is in [`Limits`]: bytes, games, half moves per game, tags, tag length, variation depth. Nothing is
//!   read past a limit, and nothing here allocates in proportion to anything but the (bounded) input.
//! * **Replayed.** Every move is turned into a legal move by the rules engine, one after the other, from the start position. A game
//!   with one illegal or unreadable move is refused whole, and the reason names the move. No text reaches Stockfish: only the
//!   replayed moves do, later.
//! * **Standard chess only.** A `Variant` tag other than standard chess refuses the game. A start position is accepted only if the
//!   rules engine calls it legal.
//! * **Finished and dated.** A game with no result, or `*`, is refused; so is one with no usable date, or one dated in the future,
//!   or one older than the analysis window. The date is the person's word for when it was played, which is why it can only ever
//!   make a game *less* weighty (outside the window it is refused), never more.
//!
//! What it does not do: read clock comments (`[%clk ...]`), so an imported game has no per-move thinking time; follow variations
//! (they are skipped); or guess. Annotations (`{...}`, `;...`, `$n`, `!`, `?`) are dropped, nothing else is.

use std::collections::BTreeMap;

use chess_core::{Outcome, Position, START_FEN};
use chrono::{NaiveDate, NaiveDateTime, NaiveTime};

#[derive(Debug, Clone)]
pub struct Limits {
    pub max_bytes: usize,
    pub max_games: usize,
    pub max_plies: usize,
    pub max_tags: usize,
    pub max_tag_len: usize,
    pub max_depth: usize,
    pub min_plies: usize,
}

impl Default for Limits {
    fn default() -> Limits {
        Limits {
            max_bytes: 1 << 20,
            max_games: 50,
            max_plies: 500,
            max_tags: 64,
            max_tag_len: 256,
            max_depth: 32,
            min_plies: 8,
        }
    }
}

/// A game read and replayed, not yet tied to a person.
#[derive(Debug, Clone, PartialEq)]
pub struct ParsedGame {
    /// Which game of the file, from 1.
    pub index: usize,
    pub white: String,
    pub black: String,
    pub start_fen: String,
    /// The moves, as the rules engine writes them (UCI).
    pub moves: Vec<String>,
    pub result: Outcome,
    pub played_at: NaiveDateTime,
}

/// Why the whole file was refused (as opposed to one game of it).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileError {
    Empty,
    TooBig(usize),
    TooManyGames(usize),
}

impl std::fmt::Display for FileError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FileError::Empty => write!(f, "There is no game in that text."),
            FileError::TooBig(n) => write!(
                f,
                "That is more than {n} bytes. Send fewer games at a time."
            ),
            FileError::TooManyGames(n) => {
                write!(f, "That is more than {n} games. Send fewer at a time.")
            }
        }
    }
}

/// One game's text before replay: its tags and its tokens.
#[derive(Default)]
struct Raw {
    tags: BTreeMap<String, String>,
    tokens: Vec<String>,
    /// The result written at the end of the moves, if any.
    marker: Option<String>,
    /// Set when the text of this game could not be read at all.
    broken: Option<String>,
}

const RESULTS: [&str; 4] = ["1-0", "0-1", "1/2-1/2", "*"];

/// Reads every game in `text`: `Ok(game)` for each that replays, `Err(reason)` for each that does not, in file order. A game
/// dated after `now` or before `earliest` is refused.
pub fn parse(
    text: &str,
    limits: &Limits,
    now: NaiveDateTime,
    earliest: NaiveDateTime,
) -> Result<Vec<Result<ParsedGame, String>>, FileError> {
    if text.len() > limits.max_bytes {
        return Err(FileError::TooBig(limits.max_bytes));
    }
    let raws = split(text, limits)?;
    if raws.is_empty() {
        return Err(FileError::Empty);
    }
    Ok(raws
        .into_iter()
        .enumerate()
        .map(|(i, raw)| replay(i + 1, raw, limits, now, earliest))
        .collect())
}

/// Cuts the text into games. Tags are `[Name "value"]` lines; the moves run to a result marker.
fn split(text: &str, limits: &Limits) -> Result<Vec<Raw>, FileError> {
    let mut games: Vec<Raw> = Vec::new();
    let mut cur: Option<Raw> = None;
    let mut chars = text.chars().peekable();
    let mut depth = 0usize;
    let mut word = String::new();
    let mut line_start = true;
    let token_budget = limits.max_plies * 3 + 64;

    // Adds the word being built to the game being read. True when it was a result marker, which ends the game.
    fn flush(word: &mut String, cur: &mut Option<Raw>, depth: usize) -> bool {
        if word.is_empty() {
            return false;
        }
        let w = std::mem::take(word);
        if depth > 0 {
            return false;
        }
        let game = cur.get_or_insert_with(Raw::default);
        if RESULTS.contains(&w.as_str()) {
            game.marker = Some(w);
            return true;
        }
        game.tokens.push(w);
        false
    }
    fn finish(
        cur: &mut Option<Raw>,
        games: &mut Vec<Raw>,
        max_games: usize,
    ) -> Result<(), FileError> {
        if let Some(g) = cur.take() {
            games.push(g);
            if games.len() > max_games {
                return Err(FileError::TooManyGames(max_games));
            }
        }
        Ok(())
    }

    while let Some(c) = chars.next() {
        if c == '\n' {
            if flush(&mut word, &mut cur, depth) {
                finish(&mut cur, &mut games, limits.max_games)?;
            }
            line_start = true;
            continue;
        }
        let at_line_start = line_start;
        line_start = false;
        match c {
            // A line starting with % is an escape for the program that wrote the file.
            '%' if at_line_start => {
                while chars.peek().is_some_and(|n| *n != '\n') {
                    chars.next();
                }
            }
            // A tag pair: only at the start of a line, and only before the moves of a game.
            '[' if at_line_start
                && depth == 0
                && cur
                    .as_ref()
                    .is_none_or(|g| g.tokens.is_empty() && g.marker.is_none()) =>
            {
                let mut line = String::new();
                let mut too_long = false;
                while let Some(n) = chars.next_if(|n| *n != '\n') {
                    if line.len() <= limits.max_tag_len * 2 + 64 {
                        line.push(n);
                    } else {
                        too_long = true;
                    }
                }
                let game = cur.get_or_insert_with(Raw::default);
                if game.broken.is_none() {
                    if too_long {
                        game.broken = Some("a tag is too long".into());
                    } else if let Some((k, v)) = tag_pair(&line, limits) {
                        if game.tags.len() >= limits.max_tags {
                            game.broken =
                                Some(format!("it has more than {} tags", limits.max_tags));
                        } else {
                            game.tags.insert(k, v);
                        }
                    } else {
                        game.broken = Some("a tag line is not in the form [Name \"value\"]".into());
                    }
                }
            }
            '[' | ']' => {
                flush(&mut word, &mut cur, depth);
            }
            '{' => {
                flush(&mut word, &mut cur, depth);
                let closed = chars.by_ref().any(|n| n == '}');
                if !closed {
                    cur.get_or_insert_with(Raw::default).broken =
                        Some("a comment is never closed".into());
                }
            }
            ';' => {
                flush(&mut word, &mut cur, depth);
                while chars.peek().is_some_and(|n| *n != '\n') {
                    chars.next();
                }
            }
            '(' => {
                flush(&mut word, &mut cur, depth);
                depth += 1;
                if depth > limits.max_depth {
                    cur.get_or_insert_with(Raw::default).broken =
                        Some("variations are nested too deeply".into());
                    depth = 0;
                }
            }
            ')' => {
                flush(&mut word, &mut cur, depth);
                depth = depth.saturating_sub(1);
            }
            c if c.is_whitespace() => {
                if flush(&mut word, &mut cur, depth) {
                    finish(&mut cur, &mut games, limits.max_games)?;
                }
            }
            c => {
                if depth == 0 {
                    word.push(c);
                    // No move or marker is longer than this: stop a hostile run of characters early.
                    if word.len() > 32 {
                        cur.get_or_insert_with(Raw::default).broken =
                            Some("a move is longer than any move can be".into());
                        word.clear();
                    }
                }
            }
        }
        // A budget, so a file that is all moves cannot grow a game without bound.
        if let Some(g) = cur.as_mut()
            && g.tokens.len() > token_budget
        {
            g.broken = Some(format!("it has more than {} half moves", limits.max_plies));
            g.tokens.clear();
        }
    }
    flush(&mut word, &mut cur, depth);
    finish(&mut cur, &mut games, limits.max_games)?;
    Ok(games)
}

/// `Name "value"` with the PGN escapes for a quote and a backslash.
fn tag_pair(line: &str, limits: &Limits) -> Option<(String, String)> {
    let line = line.trim().strip_suffix(']')?;
    let (name, rest) = line.split_once(char::is_whitespace)?;
    if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
        return None;
    }
    let inner = rest.trim().strip_prefix('"')?.strip_suffix('"')?;
    let mut value = String::new();
    let mut escaped = false;
    for c in inner.chars() {
        if escaped {
            value.push(c);
            escaped = false;
        } else if c == '\\' {
            escaped = true;
        } else if c == '"' {
            return None;
        } else {
            value.push(c);
        }
    }
    if value.chars().count() > limits.max_tag_len || value.chars().any(char::is_control) {
        return None;
    }
    Some((name.to_string(), value))
}

fn date_of(tags: &BTreeMap<String, String>) -> Result<NaiveDateTime, String> {
    let (date, time) = if tags.contains_key("UTCDate") {
        (tags.get("UTCDate"), tags.get("UTCTime"))
    } else {
        (tags.get("Date"), tags.get("Time"))
    };
    let date = date.ok_or("it has no date")?;
    let day = NaiveDate::parse_from_str(date, "%Y.%m.%d")
        .map_err(|_| format!("its date \"{date}\" is not a complete date (year, month and day)"))?;
    let time = time
        .and_then(|t| NaiveTime::parse_from_str(t, "%H:%M:%S").ok())
        .unwrap_or_else(|| NaiveTime::from_hms_opt(12, 0, 0).expect("noon"));
    Ok(day.and_time(time))
}

fn replay(
    index: usize,
    raw: Raw,
    limits: &Limits,
    now: NaiveDateTime,
    earliest: NaiveDateTime,
) -> Result<ParsedGame, String> {
    let fail = |why: String| format!("game {index}: {why}");
    if let Some(why) = raw.broken {
        return Err(fail(format!("{why}.")));
    }
    let name = |tag: &str| raw.tags.get(tag).filter(|v| !v.trim().is_empty()).cloned();
    if let Some(v) = raw.tags.get("Variant")
        && !matches!(
            v.to_ascii_lowercase().as_str(),
            "standard" | "chess" | "from position"
        )
    {
        return Err(fail(format!(
            "it is a variant (\"{v}\"), and the coach reads standard chess only."
        )));
    }
    let result = match raw
        .tags
        .get("Result")
        .map(String::as_str)
        .or(raw.marker.as_deref())
    {
        Some("1-0") => Outcome::WhiteWin,
        Some("0-1") => Outcome::BlackWin,
        Some("1/2-1/2") => Outcome::Draw,
        Some("*") => return Err(fail("it is not finished (the result is *).".into())),
        _ => return Err(fail("it has no result.".into())),
    };
    let played_at = date_of(&raw.tags).map_err(|e| fail(format!("{e}.")))?;
    if played_at > now {
        return Err(fail("it is dated in the future.".into()));
    }
    if played_at < earliest {
        return Err(fail(format!(
            "it was played on {}, before {}, which is as far back as the coach looks.",
            played_at.date(),
            earliest.date()
        )));
    }
    let start_fen = raw
        .tags
        .get("FEN")
        .cloned()
        .unwrap_or_else(|| START_FEN.to_string());
    let mut position = Position::from_fen(&start_fen)
        .map_err(|e| fail(format!("its start position is not valid: {e}")))?;
    let mut moves = Vec::new();
    for token in &raw.tokens {
        // Move numbers and numeric annotation glyphs are not moves.
        let Some(san) = clean(token) else { continue };
        if moves.len() >= limits.max_plies {
            return Err(fail(format!(
                "it has more than {} half moves.",
                limits.max_plies
            )));
        }
        let ply = moves.len() + 1;
        let illegal = || {
            fail(format!(
                "half move {ply}, \"{token}\", is not a legal move there."
            ))
        };
        let uci = position.uci_from_san(&san).map_err(|_| illegal())?;
        position = position.play(&uci).map_err(|_| illegal())?.after;
        moves.push(uci);
    }
    if moves.len() < limits.min_plies {
        return Err(fail(format!(
            "it has {} half moves, and the coach needs at least {}.",
            moves.len(),
            limits.min_plies
        )));
    }
    Ok(ParsedGame {
        index,
        white: name("White").unwrap_or_else(|| "?".into()),
        black: name("Black").unwrap_or_else(|| "?".into()),
        start_fen,
        moves,
        result,
        played_at,
    })
}

/// The SAN inside a token, or `None` for a move number or a numeric annotation glyph.
fn clean(token: &str) -> Option<String> {
    if token.starts_with('$') {
        return None;
    }
    // Zeros for castling, written by some programs.
    let bare = token.trim_end_matches(['!', '?', '+', '#']);
    if bare == "0-0" || bare == "0-0-0" {
        return Some(bare.replace('0', "O"));
    }
    // `12.`, `12...`, `12.Nf3`, `12...Nf6`
    let digits = token.len() - token.trim_start_matches(|c: char| c.is_ascii_digit()).len();
    let rest = &token[digits..];
    let rest = if digits > 0 && rest.starts_with('.') {
        rest.trim_start_matches('.')
    } else if digits > 0 {
        // Digits not followed by a dot are not a move number, and no SAN begins with a digit: let the rules engine refuse it.
        return Some(token.to_string());
    } else {
        rest
    };
    let rest = rest.trim_end_matches(['!', '?']);
    if rest.is_empty() {
        return None;
    }
    Some(rest.to_string())
}

/// Which side the person was, from what they said about themselves.
#[derive(Debug, Clone)]
pub enum Who {
    /// The name they played under: matched against the White and Black tags of each game, ignoring case.
    Name(String),
    /// Every game in the file was played as this colour.
    White,
    Black,
}

/// `true` for White. Refuses a game in which the name is on neither side, or on both.
pub fn side_of(game: &ParsedGame, who: &Who) -> Result<bool, String> {
    match who {
        Who::White => Ok(true),
        Who::Black => Ok(false),
        Who::Name(n) => {
            let n = n.trim().to_lowercase();
            let w = game.white.trim().to_lowercase() == n;
            let b = game.black.trim().to_lowercase() == n;
            match (w, b) {
                (true, false) => Ok(true),
                (false, true) => Ok(false),
                (true, true) => Err(format!("game {}: \"{n}\" played both sides.", game.index)),
                (false, false) => Err(format!(
                    "game {}: \"{n}\" is not one of the players ({} and {}).",
                    game.index, game.white, game.black
                )),
            }
        }
    }
}

/// A stable fingerprint of a game as one person played it, to recognise the same game imported twice. FNV-1a, twice over, written
/// out so it never changes with a library version. It is not a security hash: someone who forges a collision only hides their own game.
pub fn fingerprint(start_fen: &str, moves: &[String], white: bool) -> String {
    fn fnv(seed: u64, parts: &[&str]) -> u64 {
        let mut h = seed;
        for p in parts {
            for b in p.bytes().chain(std::iter::once(0)) {
                h ^= u64::from(b);
                h = h.wrapping_mul(0x0000_0100_0000_01b3);
            }
        }
        h
    }
    let joined = moves.join(" ");
    let side = if white { "w" } else { "b" };
    let parts = [start_fen, joined.as_str(), side];
    format!(
        "{:016x}{:016x}",
        fnv(0xcbf2_9ce4_8422_2325, &parts),
        fnv(0x8422_2325_cbf2_9ce4, &parts)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn now() -> NaiveDateTime {
        NaiveDate::from_ymd_opt(2026, 12, 13)
            .unwrap()
            .and_hms_opt(12, 0, 0)
            .unwrap()
    }

    fn earliest() -> NaiveDateTime {
        now() - chrono::Duration::days(90)
    }

    fn read(text: &str) -> Vec<Result<ParsedGame, String>> {
        parse(text, &Limits::default(), now(), earliest()).unwrap()
    }

    const FOOLS: &str = "[Event \"Casual\"]\n[White \"Ann\"]\n[Black \"Bob\"]\n[Date \"2026.12.01\"]\n[Result \"0-1\"]\n\n1. f3 e5 2. g4 Qh4# 0-1\n";

    /// A longer legal game (twelve half moves) for the tests that need the minimum length.
    const ITALIAN: &str = "[White \"Ann\"]\n[Black \"Bob\"]\n[Date \"2026.12.02\"]\n[Result \"1/2-1/2\"]\n\n1. e4 e5 2. Nf3 Nc6 3. Bc4 Bc5 4. c3 Nf6 5. d3 d6 6. O-O O-O 1/2-1/2\n";

    #[test]
    fn a_plain_game_is_replayed_into_legal_moves() {
        let lenient = Limits {
            min_plies: 4,
            ..Limits::default()
        };
        let games = parse(FOOLS, &lenient, now(), earliest()).unwrap();
        let g = games[0].as_ref().unwrap();
        assert_eq!(g.moves, ["f2f3", "e7e5", "g2g4", "d8h4"]);
        assert_eq!((g.white.as_str(), g.black.as_str()), ("Ann", "Bob"));
        assert_eq!(g.result, Outcome::BlackWin);
        assert_eq!(
            g.played_at.date(),
            NaiveDate::from_ymd_opt(2026, 12, 1).unwrap()
        );
    }

    #[test]
    fn a_short_game_is_refused_with_the_reason() {
        let r = read(FOOLS);
        assert!(r[0].as_ref().unwrap_err().contains("at least 8"));
    }

    #[test]
    fn several_games_come_back_each_on_its_own() {
        let both = format!("{ITALIAN}\n\n{ITALIAN}");
        let r = read(&both);
        assert_eq!(r.len(), 2);
        assert!(r.iter().all(|g| g.is_ok()), "{r:?}");
        assert_eq!(r[1].as_ref().unwrap().index, 2);
        assert_eq!(r[0].as_ref().unwrap().moves.len(), 12);
    }

    #[test]
    fn annotations_variations_clocks_and_numbers_stuck_to_moves_are_ignored() {
        let text = "[White \"A\"]\n[Black \"B\"]\n[Date \"2026.12.02\"]\n[Result \"1-0\"]\n\n1.e4 {[%clk 0:03:00]} e5?! $1 2.Nf3 (2.f4 exf4 (2...d5)) 2...Nc6 ; a comment to the end of the line\n3.Bb5 a6 4.Ba4 Nf6 1-0\n";
        let g = read(text).remove(0).unwrap();
        assert_eq!(g.moves.len(), 8);
        assert_eq!(g.moves[2], "g1f3");
        assert_eq!(g.result, Outcome::WhiteWin);
    }

    #[test]
    fn castling_may_be_written_with_zeros() {
        let text = ITALIAN.replace("O-O O-O", "0-0 0-0");
        assert_eq!(read(&text).remove(0).unwrap().moves.len(), 12);
    }

    #[test]
    fn an_illegal_move_refuses_the_game_and_names_it() {
        let bad = ITALIAN.replace("3. Bc4", "3. Bc5");
        let e = read(&bad).remove(0).unwrap_err();
        assert!(e.contains("half move 5") && e.contains("Bc5"), "{e}");
    }

    #[test]
    fn one_bad_game_does_not_spoil_the_others() {
        let bad = ITALIAN.replace("3. Bc4", "3. Bc5");
        let text = format!("{ITALIAN}\n\n{bad}\n\n{ITALIAN}");
        let r = read(&text);
        assert_eq!(r.len(), 3);
        assert!(r[0].is_ok() && r[1].is_err() && r[2].is_ok());
    }

    #[test]
    fn unfinished_undated_future_old_and_variant_games_are_refused_each_for_its_own_reason() {
        let case = |from: &str, to: &str| read(&ITALIAN.replace(from, to)).remove(0).unwrap_err();
        assert!(case("[Result \"1/2-1/2\"]", "[Result \"*\"]").contains("not finished"));
        assert!(case("[Date \"2026.12.02\"]", "[Date \"2026.??.??\"]").contains("complete date"));
        assert!(case("[Date \"2026.12.02\"]", "[Date \"2027.01.01\"]").contains("future"));
        assert!(case("[Date \"2026.12.02\"]", "[Date \"2020.01.01\"]").contains("as far back"));
        assert!(case("[Date \"2026.12.02\"]\n", "").contains("no date"));
        assert!(
            case(
                "[White \"Ann\"]",
                "[White \"Ann\"]\n[Variant \"Crazyhouse\"]"
            )
            .contains("variant")
        );
        assert!(
            case("[White \"Ann\"]", "[White \"Ann\"]\n[FEN \"not a fen\"]")
                .contains("start position")
        );
    }

    #[test]
    fn a_game_with_no_result_anywhere_is_refused() {
        let text = ITALIAN
            .replace("[Result \"1/2-1/2\"]\n", "")
            .replace(" 1/2-1/2\n", "\n");
        assert!(read(&text).remove(0).unwrap_err().contains("no result"));
    }

    #[test]
    fn the_result_tag_wins_over_the_marker_and_the_marker_stands_in_for_a_missing_tag() {
        let text = ITALIAN
            .replace("[Result \"1/2-1/2\"]\n", "")
            .replace("1/2-1/2\n", "1-0\n");
        assert_eq!(read(&text).remove(0).unwrap().result, Outcome::WhiteWin);
        let both = ITALIAN.replace("O-O 1/2-1/2", "O-O 1-0");
        assert_eq!(read(&both).remove(0).unwrap().result, Outcome::Draw);
    }

    #[test]
    fn limits_are_enforced() {
        let l = Limits {
            max_games: 2,
            ..Limits::default()
        };
        let three = format!("{ITALIAN}\n\n{ITALIAN}\n\n{ITALIAN}");
        assert_eq!(
            parse(&three, &l, now(), earliest()).unwrap_err(),
            FileError::TooManyGames(2)
        );
        let l = Limits {
            max_bytes: 100,
            ..Limits::default()
        };
        assert_eq!(
            parse(ITALIAN, &l, now(), earliest()).unwrap_err(),
            FileError::TooBig(100)
        );
        assert_eq!(
            parse("   \n\n", &Limits::default(), now(), earliest()).unwrap_err(),
            FileError::Empty
        );
        let l = Limits {
            max_plies: 6,
            ..Limits::default()
        };
        assert!(
            parse(ITALIAN, &l, now(), earliest()).unwrap()[0]
                .as_ref()
                .unwrap_err()
                .contains("more than 6")
        );
    }

    #[test]
    fn hostile_text_is_refused_without_trouble() {
        let long_tag = format!("[White \"{}\"]\n", "x".repeat(10_000));
        let nested = format!(
            "[Result \"1-0\"]\n[Date \"2026.12.02\"]\n\n1. e4 {} e5 1-0\n",
            "(".repeat(5_000)
        );
        let unclosed = "[Result \"1-0\"]\n[Date \"2026.12.02\"]\n\n1. e4 { never closed e5 1-0\n";
        let long_word = format!(
            "[Result \"1-0\"]\n[Date \"2026.12.02\"]\n\n1. {} 1-0\n",
            "e".repeat(5_000)
        );
        let junk = "[[[[ \"\"\" ]]]] {{{{ ((( \u{0}\u{1} $$$$ %%%% \n\n\n 1-0 1-0 1-0 *";
        let huge_moves = format!(
            "[Result \"1-0\"]\n[Date \"2026.12.02\"]\n\n{} 1-0\n",
            "e4 ".repeat(50_000)
        );
        for text in [
            long_tag.as_str(),
            nested.as_str(),
            unclosed,
            long_word.as_str(),
            junk,
            huge_moves.as_str(),
        ] {
            if let Ok(games) = parse(text, &Limits::default(), now(), earliest()) {
                assert!(games.iter().all(|g| g.is_err()), "{:.40}", text);
            }
        }
    }

    #[test]
    fn a_tag_value_may_hold_escaped_quotes() {
        let text = ITALIAN.replace("[White \"Ann\"]", "[White \"Ann \\\"The Hammer\\\" B\"]");
        assert_eq!(read(&text).remove(0).unwrap().white, "Ann \"The Hammer\" B");
    }

    #[test]
    fn the_person_is_found_by_name_or_by_colour() {
        let g = read(ITALIAN).remove(0).unwrap();
        assert_eq!(side_of(&g, &Who::Name(" ann ".into())), Ok(true));
        assert_eq!(side_of(&g, &Who::Name("BOB".into())), Ok(false));
        assert!(
            side_of(&g, &Who::Name("carol".into()))
                .unwrap_err()
                .contains("not one of the players")
        );
        assert_eq!(side_of(&g, &Who::Black), Ok(false));
        let mut me = g.clone();
        me.black = "Ann".into();
        assert!(
            side_of(&me, &Who::Name("Ann".into()))
                .unwrap_err()
                .contains("both sides")
        );
    }

    #[test]
    fn the_same_game_has_the_same_fingerprint_and_another_side_or_move_does_not() {
        let g = read(ITALIAN).remove(0).unwrap();
        let a = fingerprint(&g.start_fen, &g.moves, true);
        assert_eq!(a, fingerprint(&g.start_fen, &g.moves, true));
        assert_ne!(a, fingerprint(&g.start_fen, &g.moves, false));
        assert_ne!(a, fingerprint(&g.start_fen, &g.moves[..11], true));
        assert_eq!(a.len(), 32);
    }
}
