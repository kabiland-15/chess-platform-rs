-- What each person likes their board to look like and how it behaves.
--
-- One row per person and entity (BOARD, PIECES, ON_BOARD, MOVEMENT). `bits` holds every setting of that entity, each in
-- bits of its own, XOR the entity's defaults: a zero is "all defaults", so a setting added later reads as its default
-- for rows written before it existed, with no data migration. Which bit means what is the table `FIELDS` in
-- crates/server/src/settings.rs, and a test there pins it. A new entity is a new row kind, not a new column.
CREATE TABLE user_settings (
  subject     VARCHAR(128)  NOT NULL,                -- the sign-in service's id for the person
  entity      VARCHAR(12)   NOT NULL,                -- BOARD | PIECES | ON_BOARD | MOVEMENT
  bits        INT UNSIGNED  NOT NULL DEFAULT 0,
  updated_at  DATETIME(3)   NOT NULL,
  PRIMARY KEY (subject, entity)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_as_cs;
