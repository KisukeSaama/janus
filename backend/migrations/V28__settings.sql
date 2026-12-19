-- What an administrator decides for the whole deployment from the console, rather than at startup.
-- One row, held there by the check on its key: a setting is a value, not a history of values; the
-- journal is where a change is remembered.
CREATE TABLE settings (
  id SMALLINT PRIMARY KEY CHECK (id = 1),
  -- Age past which the console asks for an application's API key to be rotated. Zero never asks:
  -- a homelab rotates a key when it leaks, not on a calendar. A reminder only; nothing is refused.
  key_rotation_days INTEGER NOT NULL DEFAULT 90 CHECK (key_rotation_days >= 0),
  updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

INSERT INTO settings (id) VALUES (1);
