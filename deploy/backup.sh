#!/bin/bash
# Backs up the chess database to a compressed file and keeps the last 14. Run it from cron, for example nightly:
#   30 2 * * *  /opt/chess/backup.sh
# It needs a MySQL user that may read the chess database (chess_migrate will do, or make a read-only one) in
# ~/.my.cnf of the user that runs it, so no password is on the command line:
#   [client]
#   user=chess_migrate
#   password=...
#   host=127.0.0.1
set -euo pipefail

DIR="${CHESS_BACKUP_DIR:-/var/backups/chess}"
KEEP="${CHESS_BACKUP_KEEP:-14}"
mkdir -p "$DIR"
FILE="$DIR/chess-$(date +%Y%m%d-%H%M%S).sql.gz"

# --single-transaction: a consistent copy without stopping the server or locking its tables.
mysqldump --single-transaction --routines --default-character-set=utf8mb4 chess | gzip > "$FILE.tmp"
mv "$FILE.tmp" "$FILE"

# Forget the oldest backups.
ls -1t "$DIR"/chess-*.sql.gz | tail -n +"$((KEEP + 1))" | xargs -r rm --
echo "Backed up to $FILE"
# To restore (stop the server first):  gunzip < FILE | mysql chess
