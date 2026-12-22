-- Initial HypeUp schema.
-- All timestamps are stored as UNIX time (seconds, UTC).

CREATE TABLE users (
    id            INTEGER PRIMARY KEY AUTOINCREMENT,
    name          TEXT    NOT NULL,
    email         TEXT    NOT NULL UNIQUE,
    password_hash TEXT    NOT NULL,
    created_at    INTEGER NOT NULL
);

CREATE TABLE sessions (
    token      TEXT    PRIMARY KEY,
    user_id    INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    expires_at INTEGER NOT NULL
);
CREATE INDEX idx_sessions_user ON sessions(user_id);

CREATE TABLE monitors (
    id               INTEGER PRIMARY KEY AUTOINCREMENT,
    user_id          INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    name             TEXT    NOT NULL,
    url              TEXT    NOT NULL,
    interval_secs    INTEGER NOT NULL DEFAULT 60,
    timeout_secs     INTEGER NOT NULL DEFAULT 10,
    enabled          INTEGER NOT NULL DEFAULT 1,
    -- 'pending' (never checked yet), 'up', or 'down'
    status           TEXT    NOT NULL DEFAULT 'pending',
    last_checked_at  INTEGER,
    last_status_code INTEGER,
    last_response_ms INTEGER,
    last_error       TEXT,
    created_at       INTEGER NOT NULL
);
CREATE INDEX idx_monitors_user ON monitors(user_id);

CREATE TABLE checks (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    monitor_id  INTEGER NOT NULL REFERENCES monitors(id) ON DELETE CASCADE,
    checked_at  INTEGER NOT NULL,
    is_up       INTEGER NOT NULL,
    status_code INTEGER,
    response_ms INTEGER,
    error       TEXT
);
CREATE INDEX idx_checks_monitor_time ON checks(monitor_id, checked_at);

CREATE TABLE incidents (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    monitor_id  INTEGER NOT NULL REFERENCES monitors(id) ON DELETE CASCADE,
    started_at  INTEGER NOT NULL,
    resolved_at INTEGER,
    reason      TEXT    NOT NULL
);
CREATE INDEX idx_incidents_monitor ON incidents(monitor_id, started_at);
