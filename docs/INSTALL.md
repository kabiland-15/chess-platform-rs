# Installing on Linux and Windows

The server is one program (`chess-server`, with the web board inside it) that needs **MySQL 8** and **Stockfish**. The
coach is the same program started a second time (`chess-server worker`).

> The Linux steps and the Windows scripts have **not been run on Linux or Windows**: the project is developed on a Mac.
> Try them on a spare machine first.

## Install from a zip (no source code on the server)

Build the zip once, on a machine of the same system as the server, then only copy and unzip it:

```bash
./deploy/package/package.sh
```

It writes `target/package/chess-bundle-<system>-<processor>.zip` with the IAM, the chess server, the settings file, the
database scripts and a start script. On the server, install MySQL 8 and Stockfish, unzip, and follow `README.txt` inside.
On Windows the zip is built by `deploy\package\package.ps1`.

In `config/server.env`, `IAM_PUBLIC_URL` and `CHESS_PUBLIC_URL` are the only lines that change when the addresses change, and
`RUN=iam` / `RUN=chess` puts the sign-in service on its own machine, shared by several applications. `README.txt` in the zip
lists what a domain needs once: DNS, nginx with certificates, keys, mail and new databases.

`.github/workflows/release.yml` builds all three zips on GitHub and attaches them to a release when a `v*` tag is pushed.
It needs `IAM` and `logbook` on GitHub (and a `REPO_TOKEN` secret if they are private). **It has not been run**, and neither
have the Windows scripts.

## Folders

Building needs three repositories side by side, with these names:

```
some-folder/
  ChessPlatform/   this repository
  logbook/         the logging library
  IAM/             the sign-in service (the server uses its iam-client crate)
```

## Linux (Ubuntu or Debian; other distributions have the same packages under other names)

1. Tools, database and engine:

   ```bash
   sudo apt update && sudo apt install -y build-essential curl git mysql-server stockfish
   ```

   ```bash
   curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
   ```

2. Database. Change the two passwords in `deploy/mysql-setup.sql` first:

   ```bash
   sudo mysql < deploy/mysql-setup.sql
   ```

3. Build and install:

   ```bash
   cargo build --release -p server
   ```

   ```bash
   sudo deploy/linux/install.sh
   ```

4. Edit `/etc/chess/chess.env` (database password, sign-in; Stockfish is `/usr/games/stockfish`), then follow the steps
   the script printed. TLS and a public address: `deploy/nginx.conf`. Backups: `deploy/backup.sh`.

Just trying it on your own machine: skip the install and run `./run.sh` with `CHESS_DATABASE_URL` set.

## Windows 10/11 or Server

1. Install, in this order:
   * **Visual Studio Build Tools** with "Desktop development with C++" (Rust needs its compiler and linker)
   * **Rust** from <https://rustup.rs>
   * **MySQL 8** with the MySQL Installer
   * **Git**
   * **Stockfish** from <https://stockfishchess.org/download/>, unpacked so that `C:\stockfish\stockfish.exe` exists
2. Database. Change the two passwords in `deploy\mysql-setup.sql`, then in the *MySQL Command Line Client* (as root):

   ```sql
   SOURCE C:/path/to/ChessPlatform/deploy/mysql-setup.sql
   ```

3. Build, then install from an **Administrator** PowerShell:

   ```powershell
   cargo build --release -p server
   powershell -ExecutionPolicy Bypass -File deploy\windows\install.ps1
   ```

4. Edit `C:\chess\chess.env`. With the two users of `mysql-setup.sql`, either create the tables once with the schema user
   and set `CHESS_DB_MIGRATE=false`:

   ```powershell
   $env:CHESS_DATABASE_URL="mysql://chess_migrate:PASSWORD@127.0.0.1:3306/chess"; $env:CHESS_LOG_DIR="C:\chess\logs"
   C:\chess\chess-server.exe migrate
   ```

5. Start and check:

   ```powershell
   Start-ScheduledTask ChessServer; Start-ScheduledTask ChessCoach
   curl.exe http://127.0.0.1:8080/api/v1/health
   ```

The two tasks start with Windows and restart after a failure. Stopping a task ends the program at once, without the
graceful stop Linux gets: stop it when no match is being played.

To try it without installing:

```powershell
$env:CHESS_DATABASE_URL="mysql://chess_app:PASSWORD@127.0.0.1:3306/chess"
$env:STOCKFISH_PATH="C:\stockfish\stockfish.exe"
cargo run --release -p server
```

Running the tests on Windows is not supported: some of them use Unix-only stand-ins for Stockfish.

## A database made by an earlier version

The tables are made by one migration, `crates/server/migrations/0001_init.sql`, meant for an empty database (see
[schema.md](schema.md)). A database made before it was written cannot be upgraded: the server refuses to start on it. Keep
a copy if you want the data (`mysqldump --single-transaction chess > chess.sql`), then drop the database and create it
again with `deploy/mysql-setup.sql`.

## Id ranges

Every account gets a block of `CHESS_ID_BLOCK_SIZE` numbers (default 1000000) for its primary keys, and another block by
itself when that is used up. With `CHESS_ID_AUTO_EXTEND=false` a used-up account is refused until you extend it:

```bash
chess-server ids show <subject>
chess-server ids extend <subject> 500000
```

`<subject>` is the sign-in service's id for the person (`@system` for the server's own rows). Both need
`CHESS_DATABASE_URL`, and a user that may write to the database.
