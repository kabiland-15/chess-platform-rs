//! Reads UCI `info` lines.

/// A complete search line: depth, rank, score and moves.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Info {
    pub depth: u32,
    pub multipv: u32,
    pub cp: Option<i32>,
    pub mate: Option<i32>,
    pub pv: Vec<String>,
}

/// Returns the line if it carries depth, a score and a pv. Lines with a lowerbound or upperbound score, lines without
/// a pv, and `info string` lines are ignored, because their scores are not final.
pub fn parse_info(line: &str) -> Option<Info> {
    if !line.starts_with("info ") {
        return None;
    }
    let t: Vec<&str> = line.split_whitespace().collect();
    if t.get(1) == Some(&"string") {
        return None;
    }
    let mut depth = None;
    let mut multipv = 1;
    let mut cp = None;
    let mut mate = None;
    let mut bound = false;
    let mut pv: Vec<String> = Vec::new();

    let mut i = 1;
    while i < t.len() {
        match t[i] {
            "depth" => {
                i += 1;
                depth = Some(t.get(i)?.parse::<u32>().ok()?);
            }
            "multipv" => {
                i += 1;
                multipv = t.get(i)?.parse::<u32>().ok()?;
            }
            "score" => {
                let kind = *t.get(i + 1)?;
                let value = t.get(i + 2)?.parse::<i32>().ok()?;
                i += 2;
                match kind {
                    "cp" => cp = Some(value),
                    "mate" => mate = Some(value),
                    _ => {}
                }
            }
            "lowerbound" | "upperbound" => bound = true,
            "pv" => {
                pv = t[i + 1..].iter().map(|s| s.to_string()).collect();
                break;
            }
            // nodes, nps, time, seldepth, hashfull, tbhits, wdl ... not needed
            _ => {}
        }
        i += 1;
    }
    if bound || pv.is_empty() || (cp.is_none() && mate.is_none()) {
        return None;
    }
    Some(Info {
        depth: depth?,
        multipv,
        cp,
        mate,
        pv,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_depth_score_and_pv() {
        let info = parse_info(
            "info depth 18 seldepth 25 multipv 2 score cp -34 nodes 123456 nps 1000000 hashfull 12 tbhits 0 time 123 pv e7e5 g1f3 b8c6",
        )
        .unwrap();
        assert_eq!(info.depth, 18);
        assert_eq!(info.multipv, 2);
        assert_eq!(info.cp, Some(-34));
        assert_eq!(info.mate, None);
        assert_eq!(info.pv, ["e7e5", "g1f3", "b8c6"]);
    }

    #[test]
    fn reads_mate_scores() {
        let info =
            parse_info("info depth 12 seldepth 3 multipv 1 score mate 3 nodes 10 pv h5f7 e8f7")
                .unwrap();
        assert_eq!(info.mate, Some(3));
        assert_eq!(info.cp, None);
        assert_eq!(
            parse_info("info depth 5 score mate -2 pv a1a2")
                .unwrap()
                .mate,
            Some(-2)
        );
    }

    #[test]
    fn multipv_defaults_to_one() {
        assert_eq!(
            parse_info("info depth 1 score cp 20 pv e2e4")
                .unwrap()
                .multipv,
            1
        );
    }

    #[test]
    fn ignores_lines_that_are_not_final_search_lines() {
        for line in [
            "info string NNUE evaluation using nn-1234.nnue",
            "info depth 10 currmove e2e4 currmovenumber 1",
            "info depth 10 score cp 20 lowerbound nodes 5 pv e2e4",
            "info depth 10 score cp 20 upperbound nodes 5 pv e2e4",
            "info depth 0 score mate 0",
            "bestmove e2e4 ponder e7e5",
            "info depth x score cp 1 pv e2e4",
            "info depth 3 score cp",
            "",
        ] {
            assert_eq!(parse_info(line), None, "should be ignored: {line:?}");
        }
    }
}
