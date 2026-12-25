#!/bin/bash
# Installs a built chess server on Linux as two systemd services. Run from the repository, after
# `cargo build --release -p server` (as yourself, not as root):
#     sudo deploy/linux/install.sh
# Safe to run again (an upgrade): the settings in /etc/chess/chess.env are never overwritten.
set -euo pipefail
cd "$(dirname "$0")/../.."

[ "$(id -u)" -eq 0 ] || { echo "Run with sudo." >&2; exit 1; }
[ -x target/release/chess-server ] || { echo "Build first: cargo build --release -p server" >&2; exit 1; }
command -v systemctl >/dev/null || { echo "This script needs systemd." >&2; exit 1; }

id chess >/dev/null 2>&1 || useradd --system --no-create-home --shell /usr/sbin/nologin chess
install -d -m 755 /opt/chess
install -d -m 750 -o root -g chess /etc/chess
install -d -m 750 -o chess -g chess /var/log/chess
install -m 755 target/release/chess-server /opt/chess/chess-server
if [ ! -e /etc/chess/chess.env ]; then
  install -m 640 -o root -g chess deploy/chess.env.example /etc/chess/chess.env
  echo "Created /etc/chess/chess.env: edit it (database password, sign-in, Stockfish path) before starting."
fi
install -m 644 deploy/chess.service deploy/chess-coach.service /etc/systemd/system/
systemctl daemon-reload

cat <<'NEXT'
Installed. Next:
  1. Edit /etc/chess/chess.env
  2. Create the tables (with the chess_migrate database user):
       sudo -u chess env CHESS_DATABASE_URL='mysql://chess_migrate:PASSWORD@127.0.0.1:3306/chess' CHESS_LOG_DIR=/var/log/chess /opt/chess/chess-server migrate
  3. sudo systemctl enable --now chess chess-coach     (after an upgrade: sudo systemctl restart chess chess-coach)
  4. curl http://127.0.0.1:8080/api/v1/health
NEXT
