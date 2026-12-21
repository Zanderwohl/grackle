-- Existing account-page sessions and handoffs do not identify their originating app.
DELETE FROM auth_codes WHERE purpose = 'web';
DELETE FROM sessions WHERE kind = 'web';

ALTER TABLE auth_codes ADD COLUMN parent_session BLOB REFERENCES sessions(token_hash) ON DELETE CASCADE;
ALTER TABLE sessions ADD COLUMN parent_session BLOB REFERENCES sessions(token_hash) ON DELETE CASCADE;
CREATE INDEX codes_by_parent ON auth_codes(parent_session);
CREATE INDEX sessions_by_parent ON sessions(parent_session);
