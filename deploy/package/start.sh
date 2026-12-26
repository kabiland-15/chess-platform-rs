#!/bin/bash
# Starts the sign-in service, the chess server and the coach worker from the unzipped folder. Ctrl-C stops all three.
set -euo pipefail
cd "$(dirname "$0")"

if [ ! -f config/server.env ]; then
  echo "Copy config/server.env.example to config/server.env and fill it in first."
  exit 1
fi
set -a
. config/server.env
set +a
: "${IAM_DATABASE_URL:?is not set in config/server.env}"
: "${CHESS_DATABASE_URL:?is not set in config/server.env}"

mkdir -p logs
export IAM_LOG_DIR="${IAM_LOG_DIR:-logs}" CHESS_LOG_DIR="${CHESS_LOG_DIR:-logs}"
export IAM_MAIL_LOG_FILE="${IAM_MAIL_LOG_FILE:-logs/iam-mail-dev.log}"
if [ -z "${STOCKFISH_PATH:-}" ]; then
  if command -v stockfish >/dev/null 2>&1; then
    export STOCKFISH_PATH="$(command -v stockfish)"
  elif [ -x /usr/games/stockfish ]; then
    export STOCKFISH_PATH=/usr/games/stockfish
  else
    echo "Stockfish was not found: engine moves and the coach will not work. Install it or set STOCKFISH_PATH."
  fi
fi

# SKIP_MIGRATE=true when the tables are created separately with a schema account.
if [ "${SKIP_MIGRATE:-}" != true ]; then bin/iam-server migrate; fi
if [ "${TEST_USERS:-}" = true ]; then
  bin/iam-server dev-users --out .iam-dev --chess-origin "http://localhost:${CHESS_PORT:-8080}"
  set -a
  . .iam-dev/chess-iam.env
  set +a
fi
if [ "${SKIP_MIGRATE:-}" != true ]; then bin/chess-server migrate; fi

pids=()
stop() {
  trap - EXIT INT TERM
  [ "${#pids[@]}" -gt 0 ] && kill "${pids[@]}" 2>/dev/null
  wait 2>/dev/null
}
trap stop EXIT
trap 'exit 0' INT TERM

bin/iam-server & pids+=($!)
bin/chess-server & pids+=($!)
bin/chess-server worker & pids+=($!)

echo
echo "Board: http://localhost:${CHESS_PORT:-8080}    Sign-in service: http://localhost:${IAM_PORT:-9000}"
while true; do
  for pid in "${pids[@]}"; do
    if ! kill -0 "$pid" 2>/dev/null; then
      echo "One of the programs stopped; see the logs folder. Stopping the others."
      exit 1
    fi
  done
  sleep 2
done
