//! Stand-in engines for tests: tiny shell scripts that speak just enough UCI, and a finder for a real Stockfish.
#![allow(dead_code)]

use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use engine::{EngineSettings, StockfishEngine};

/// Writes an executable shell script that speaks just enough UCI. `on_go` is the shell run for a `go` command.
pub fn fake_engine(dir: &Path, on_go: &str) -> String {
    write_script(
        dir,
        "fake-stockfish.sh",
        &format!(
            r#"#!/bin/bash
while read -r line; do
  case "$line" in
    uci) echo "id name FakeFish 1"
         echo "option name Skill Level type spin default 20 min 0 max 20"
         echo "option name MultiPV type spin default 1 min 1 max 500"
         echo "uciok";;
    isready) echo "readyok";;
    go*) {on_go};;
    quit) exit 0;;
  esac
done
"#
        ),
    )
}

/// A script that also appends every line it receives to `log`.
pub fn logging_engine(dir: &Path, on_go: &str, log: &Path) -> String {
    write_script(
        dir,
        "logging-stockfish.sh",
        &format!(
            r#"#!/bin/bash
while read -r line; do
  echo "$line" >> '{log}'
  case "$line" in
    uci) echo "id name FakeFish 1"
         echo "option name Skill Level type spin default 20 min 0 max 20"
         echo "option name MultiPV type spin default 1 min 1 max 500"
         echo "uciok";;
    isready) echo "readyok";;
    go*) {on_go};;
    quit) exit 0;;
  esac
done
"#,
            log = log.display()
        ),
    )
}

fn write_script(dir: &Path, name: &str, body: &str) -> String {
    let path = dir.join(name);
    std::fs::write(&path, body).expect("write the fake engine");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))
        .expect("make it executable");
    path.to_string_lossy().into_owned()
}

/// `STOCKFISH_PATH` if it names an executable file, else the usual install locations. `None` when none is found.
pub fn real_stockfish() -> Option<String> {
    let mut candidates: Vec<String> = Vec::new();
    if let Ok(env) = std::env::var("STOCKFISH_PATH")
        && !env.trim().is_empty()
    {
        candidates.push(env);
    }
    candidates.extend(
        [
            "/opt/homebrew/bin/stockfish",
            "/usr/local/bin/stockfish",
            "/usr/games/stockfish",
            "/usr/bin/stockfish",
        ]
        .map(String::from),
    );
    candidates.into_iter().find(|c| {
        std::fs::metadata(c).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    })
}

pub fn engine_at(path: &str) -> StockfishEngine {
    StockfishEngine::new(EngineSettings::new(Some(path.to_string())))
}
