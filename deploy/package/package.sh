#!/bin/bash
# Builds one zip with everything a server needs, for the system this runs on (a Linux zip must be built on Linux).
# Needs ChessPlatform, IAM and logbook side by side.    ./deploy/package/package.sh
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
IAM="$(cd "${IAM_DIR:-$ROOT/../IAM}" && pwd)"
os="$(uname -s | tr '[:upper:]' '[:lower:]')"
if [ "$os" = darwin ]; then os=macos; fi
name="chess-bundle-$os-$(uname -m)"
out="$ROOT/target/package/$name"
if [ -f "$out/config/server.env" ]; then
  echo "$out has your settings (config/server.env) and perhaps keys. Move that folder away first; nothing was changed."
  exit 1
fi

(cd "$ROOT" && cargo build --release -p server)
(cd "$IAM" && cargo build --release -p iam-server)

rm -rf "$out" "$out.zip"
mkdir -p "$out/bin" "$out/config" "$out/sql" "$out/deploy"
cp "$ROOT/target/release/chess-server" "$IAM/target/release/iam-server" "$out/bin/"
cp "$ROOT/deploy/package/start.sh" "$ROOT/deploy/package/env.sh" "$ROOT/deploy/package/iam.sh" "$ROOT/deploy/package/start.ps1" "$ROOT/deploy/package/README.txt" "$out/"
cp "$ROOT/deploy/package/server.env.example" "$out/config/"
cp "$ROOT/deploy/package/dev-databases.sql" "$out/sql/"
cp "$ROOT/deploy/mysql-setup.sql" "$out/sql/chess-setup.sql"
cp "$IAM/deploy/mysql-setup.sql" "$out/sql/iam-setup.sql"
cp "$ROOT/deploy/chess.service" "$ROOT/deploy/chess-coach.service" "$ROOT/deploy/chess.env.example" \
  "$ROOT/deploy/nginx.conf" "$ROOT/deploy/backup.sh" "$out/deploy/"
cp "$IAM/deploy/iam.service" "$IAM/deploy/iam.env.example" "$IAM/deploy/grant-app-user.sh" \
  "$IAM/deploy/iam-partitions.service" "$IAM/deploy/iam-partitions.timer" "$out/deploy/"
cp "$IAM/deploy/nginx.conf" "$out/deploy/iam-nginx.conf"
cp "$IAM/docs/DEPLOY.md" "$out/deploy/IAM-DEPLOY.md"
chmod +x "$out/start.sh" "$out/iam.sh" "$out/bin/"*

(cd "$ROOT/target/package" && zip -qr "$name.zip" "$name")
echo "Made $out.zip ($(du -h "$out.zip" | cut -f1 | tr -d ' '))"
