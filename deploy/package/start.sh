#!/bin/bash
# Starts the sign-in service, the chess server and the coach worker from the unzipped folder. Ctrl-C stops them.
# RUN in config/server.env picks the part: all (default), iam (only sign-in) or chess (sign-in runs elsewhere).
set -euo pipefail
cd "$(dirname "$0")"

. ./env.sh
load_settings
case "$RUN" in
  all | iam | chess) ;;
  *) echo "RUN=$RUN in config/server.env is not one of: all, iam, chess."; exit 1 ;;
esac
run_iam=true run_chess=true
if [ "$RUN" = chess ]; then run_iam=false; fi
if [ "$RUN" = iam ]; then run_chess=false; fi

if [ "$run_iam" = true ]; then : "${IAM_DATABASE_URL:?is not set in config/server.env}"; fi
if [ "$run_chess" = true ]; then : "${CHESS_DATABASE_URL:?is not set in config/server.env}"; fi
if [ "${TEST_USERS:-}" = true ] && { [ "$RUN" != all ] || [ -n "${IAM_PUBLIC_URL:-}${CHESS_PUBLIC_URL:-}" ]; }; then
  echo "TEST_USERS=true is only for trying it on this machine. Remove it, and make people with ./iam.sh user create."
  exit 1
fi
if [ "$RUN" = chess ] && [ -z "${IAM_PUBLIC_URL:-}${CHESS_IAM_ISSUER:-}" ]; then
  echo "RUN=chess needs IAM_PUBLIC_URL, the address of the sign-in service."
  exit 1
fi
apply_public_urls

mkdir -p logs
if [ "$run_chess" = true ] && [ -z "${STOCKFISH_PATH:-}" ]; then
  if command -v stockfish >/dev/null 2>&1; then
    export STOCKFISH_PATH="$(command -v stockfish)"
  elif [ -x /usr/games/stockfish ]; then
    export STOCKFISH_PATH=/usr/games/stockfish
  else
    echo "Stockfish was not found: engine moves and the coach will not work. Install it or set STOCKFISH_PATH."
  fi
fi

board="${CHESS_PUBLIC_URL:-http://localhost:${CHESS_PORT:-8080}}"
signin="${IAM_PUBLIC_URL:-http://localhost:${IAM_PORT:-9000}}"

# SKIP_MIGRATE=true when the tables are created separately with a schema account.
if [ "$run_iam" = true ] && [ "${SKIP_MIGRATE:-}" != true ]; then bin/iam-server migrate; fi

# Tell the sign-in service where the board is (again on every start, so a new address in server.env is enough), and give
# the chess server its settings the first time.
if [ "${TEST_USERS:-}" = true ]; then
  bin/iam-server dev-users --out .iam-dev --chess-origin "$board"
  set -a
  . .iam-dev/chess-iam.env
  set +a
elif [ "$run_iam" = true ]; then
  generated=config/chess-iam.env
  if [ "$run_chess" = true ] && [ -z "${CHESS_IAM_API_CLIENT_SECRET:-}" ] && [ ! -f "$generated" ]; then
    printed="$(bin/iam-server setup-chess --chess-origin "$board" --rotate-secret)"
    (umask 077 && printf '%s\n' "$printed" | sed -n 's/^  \(CHESS_[A-Z_]*=.*\)$/\1/p' > "$generated")
    echo "Wrote the chess server's sign-in settings to $generated"
  elif [ -n "${CHESS_PUBLIC_URL:-}" ] || [ "$run_chess" = true ]; then
    # The first run of a separate sign-in service prints the CHESS_IAM_* lines to put into the chess machine's server.env.
    bin/iam-server setup-chess --chess-origin "$board"
  fi
  if [ "$run_chess" = true ] && [ -f "$generated" ]; then
    set -a
    . "$generated"
    . config/server.env
    set +a
  fi
fi
apply_public_urls
if [ "$run_chess" = true ]; then export CHESS_AUTH="${CHESS_AUTH:-iam}"; fi
write_nginx

if [ "$run_chess" = true ] && [ "${SKIP_MIGRATE:-}" != true ]; then bin/chess-server migrate; fi

pids=()
stop() {
  trap - EXIT INT TERM
  [ "${#pids[@]}" -gt 0 ] && kill "${pids[@]}" 2>/dev/null
  wait 2>/dev/null
}
trap stop EXIT
trap 'exit 0' INT TERM

if [ "$run_iam" = true ]; then bin/iam-server & pids+=($!); fi
if [ "$run_chess" = true ]; then
  bin/chess-server & pids+=($!)
  bin/chess-server worker & pids+=($!)
fi

echo
if [ "$run_chess" = true ]; then echo "Board: $board"; fi
echo "Sign-in service: $signin"
while true; do
  for pid in "${pids[@]}"; do
    if ! kill -0 "$pid" 2>/dev/null; then
      echo "One of the programs stopped; see the logs folder. Stopping the others."
      exit 1
    fi
  done
  sleep 2
done
