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

A DOMAIN
   In config/server.env set the two addresses (two names that both point to the server):
       IAM_PUBLIC_URL=https://login.yourdomain.com
       CHESS_PUBLIC_URL=https://chess.yourdomain.com
   Changing domain later means changing those two lines and starting again: the issuer, the allowed origins, the
   redirect addresses and config/nginx/*.conf follow from them.
   Once per machine you also need: DNS for both names; nginx with a certificate for each (config/nginx/ has the
   settings, written at start; get certificates with certbot, then copy them into nginx); and in server.env remove
   TEST_USERS and set IAM_KEK, IAM_HMAC_KEY and the mail settings. Start with NEW databases: what was stored while
   trying it on localhost is locked with the development keys.
   People: ./iam.sh user create ... and ./iam.sh access grant --user ... --app chess (Windows: bin\iam-server.exe
   with the same settings in the environment).

SIGN-IN ON ITS OWN SERVER (one IAM for several applications)
   Unzip on both machines. The same two address lines go in both server.env files.
     Sign-in machine:  RUN=iam, IAM_DATABASE_URL, keys and mail. Its first start prints CHESS_IAM_* lines.
     Chess machine:    RUN=chess, CHESS_DATABASE_URL, and those CHESS_IAM_* lines.
   The chess machine reaches the sign-in service over https only. If you switch on CHESS_IAM_INTROSPECT=always, also
   allow the chess machine's IP address under "location /api/iam/" in the sign-in machine's nginx.
   Another application: register it with ./iam.sh app register, client register and access grant (./iam.sh help);
   when it moves, ./iam.sh client set-redirects.

A REAL SERVER
   Do not use TEST_USERS. Use the two accounts per database of sql/iam-setup.sql and sql/chess-setup.sql, TLS through
   nginx, and the services in deploy/ (Linux). The steps are in deploy/IAM-DEPLOY.md.

A NEW VERSION
   Unzip it to a new folder, copy config/server.env (and the .iam-dev and .iam-dev-keys files, if there) across, and
   start it. Back up the databases first.
