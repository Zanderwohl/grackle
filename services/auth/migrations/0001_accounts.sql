-- Times are Unix seconds. Tokens and codes are stored as SHA-256 hashes, never as sent.

CREATE TABLE accounts (
    id          TEXT PRIMARY KEY,           -- UUIDv7
    name        TEXT NOT NULL,
    name_key    TEXT NOT NULL UNIQUE,       -- the name with ASCII letters lowercased
    created_at  INTEGER NOT NULL,
    renamed_at  INTEGER
);

CREATE TABLE identities (
    provider    TEXT NOT NULL,              -- 'google' | 'steam' | 'playtest'
    subject     TEXT NOT NULL,
    account_id  TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    linked_at   INTEGER NOT NULL,
    PRIMARY KEY (provider, subject),
    UNIQUE (account_id, provider)
);

CREATE TABLE sessions (
    token_hash  BLOB PRIMARY KEY,
    account_id  TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    kind        TEXT NOT NULL,              -- 'app' | 'web'
    created_at  INTEGER NOT NULL,
    last_used   INTEGER NOT NULL,
    expires_at  INTEGER NOT NULL,
    label       TEXT NOT NULL
);
CREATE INDEX sessions_by_account ON sessions(account_id);

CREATE TABLE auth_codes (
    code_hash       BLOB PRIMARY KEY,
    account_id      TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    purpose         TEXT NOT NULL,          -- 'app' | 'web'
    code_challenge  TEXT,
    expires_at      INTEGER NOT NULL
);

CREATE TABLE signing_keys (
    kid         TEXT PRIMARY KEY,
    private_key BLOB NOT NULL,              -- Ed25519 seed, 32 bytes
    created_at  INTEGER NOT NULL,
    retired_at  INTEGER
);

CREATE TABLE name_history (
    account_id  TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    name        TEXT NOT NULL,
    until       INTEGER NOT NULL
);
