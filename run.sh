#!/bin/bash
# Builds a release binary and starts the server. Needs Rust and Stockfish.
#   export STOCKFISH_PATH="$(command -v stockfish)"
#   ./run.sh
set -euo pipefail
cd "$(dirname "$0")"

if [ -z "${STOCKFISH_PATH:-}" ]; then
  if command -v stockfish >/dev/null 2>&1; then
    export STOCKFISH_PATH="$(command -v stockfish)"
  else
    echo "Stockfish was not found. The server will start, but analysis and engine moves will fail."
    echo "Install it (macOS: brew install stockfish) and run:  export STOCKFISH_PATH=\"\$(command -v stockfish)\""
  fi
fi

cargo build --release -p server
exec target/release/chess-server
