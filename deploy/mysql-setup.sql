-- Run once, as a MySQL administrator, on the machine that hosts the central MySQL server:
--     mysql -u root -p < deploy/mysql-setup.sql
-- Change both passwords first. Nothing here touches any other database on the server (the sign-in service's, for one).
--
-- Two users, so the running server holds no rights to change the schema:
--   chess_migrate  owns the tables. Used only by `chess-server migrate`, at install and at each upgrade.
--   chess_app      what the server runs as. It can read and write rows, and nothing else.

CREATE DATABASE IF NOT EXISTS chess
  CHARACTER SET utf8mb4
  COLLATE utf8mb4_0900_as_cs;  -- case- and accent-sensitive: the sign-in service's ids "Alice" and "alice" are two people

CREATE USER IF NOT EXISTS 'chess_migrate'@'127.0.0.1' IDENTIFIED BY 'CHANGE-ME-migrate';
GRANT ALL PRIVILEGES ON chess.* TO 'chess_migrate'@'127.0.0.1';

CREATE USER IF NOT EXISTS 'chess_app'@'127.0.0.1' IDENTIFIED BY 'CHANGE-ME-app';
GRANT SELECT, INSERT, UPDATE, DELETE ON chess.* TO 'chess_app'@'127.0.0.1';

-- If the chess server will later run on another machine, create the same two users for that machine's address
-- ('chess_app'@'10.0.0.5', say), and turn on TLS for the connection (see "Scaling" in the README).
