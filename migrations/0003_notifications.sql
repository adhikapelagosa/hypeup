-- Email notifications (an "outbox").
--
-- A row is written in the same transaction that opens or resolves an
-- incident, so a status change and its notification can never get out of
-- step. A background sender delivers the rows and retries on failure.
-- The unique index allows at most one 'down' and one 'up' email per incident.

CREATE TABLE notifications (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    user_id         INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    monitor_id      INTEGER NOT NULL REFERENCES monitors(id) ON DELETE CASCADE,
    incident_id     INTEGER NOT NULL REFERENCES incidents(id) ON DELETE CASCADE,
    -- 'down' or 'up'
    kind            TEXT    NOT NULL,
    -- 'pending', 'sent', 'failed' (gave up after retries) or 'skipped'
    status          TEXT    NOT NULL DEFAULT 'pending',
    attempts        INTEGER NOT NULL DEFAULT 0,
    next_attempt_at INTEGER NOT NULL,
    created_at      INTEGER NOT NULL,
    sent_at         INTEGER,
    last_error      TEXT
);
CREATE UNIQUE INDEX idx_notifications_incident_kind ON notifications(incident_id, kind);
CREATE INDEX idx_notifications_pending ON notifications(status, next_attempt_at);
CREATE INDEX idx_notifications_monitor ON notifications(monitor_id, id);
