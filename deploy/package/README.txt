Chess platform: sign-in service (IAM), chess server, coach worker.
No source code, Rust or Git is needed. MySQL 8 and Stockfish must be installed on this machine.

1. Database (first time). Change the password in sql/dev-databases.sql, then as the MySQL administrator:
       mysql -u root -p < sql/dev-databases.sql
2. Copy config/server.env.example to config/server.env and put the same password in it.
3. Start:
       Linux / macOS:   ./start.sh
       Windows:         powershell -ExecutionPolicy Bypass -File start.ps1
   macOS blocks downloaded unsigned programs. Once, in this folder:  xattr -dr com.apple.quarantine .

TESTING WITH TWO PEOPLE (TEST_USERS=true in server.env)
   The two e-mail addresses and passwords are in .iam-dev/test-users.txt.
   Open http://localhost:8080 in a normal window and sign in as the first; open it in a PRIVATE window (or a second
   browser) and sign in as the second. Two tabs of one window share the sign-in, so they are the same person.
   In the first window: Friends > Invite a friend. Paste the link into the private window.

A REAL SERVER
   Do not use TEST_USERS. Use the two accounts per database of sql/iam-setup.sql and sql/chess-setup.sql, TLS through
   nginx, and the services in deploy/ (Linux). The steps are in deploy/IAM-DEPLOY.md.

A NEW VERSION
   Unzip it to a new folder, copy config/server.env (and the .iam-dev and .iam-dev-keys files, if there) across, and
   start it. Back up the databases first.
