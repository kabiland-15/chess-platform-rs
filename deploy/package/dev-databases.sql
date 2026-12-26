-- Development only: two databases and one account for both. Change the password here and in config/server.env.
-- Run as the MySQL administrator:  mysql -u root -p < sql/dev-databases.sql
CREATE DATABASE IF NOT EXISTS iam_dev CHARACTER SET utf8mb4;
CREATE DATABASE IF NOT EXISTS chess_dev CHARACTER SET utf8mb4;
CREATE USER IF NOT EXISTS 'gameadmin'@'localhost' IDENTIFIED BY 'change-me';
CREATE USER IF NOT EXISTS 'gameadmin'@'127.0.0.1' IDENTIFIED BY 'change-me';
GRANT ALL PRIVILEGES ON iam_dev.* TO 'gameadmin'@'localhost';
GRANT ALL PRIVILEGES ON chess_dev.* TO 'gameadmin'@'localhost';
GRANT ALL PRIVILEGES ON iam_dev.* TO 'gameadmin'@'127.0.0.1';
GRANT ALL PRIVILEGES ON chess_dev.* TO 'gameadmin'@'127.0.0.1';
