CREATE TABLE companions (
    id TEXT PRIMARY KEY,
    manifest_version INTEGER NOT NULL,
    config_json TEXT NOT NULL,
    created_at TEXT NOT NULL
);
CREATE TABLE conversations (
    id TEXT PRIMARY KEY,
    companion_id TEXT NOT NULL REFERENCES companions(id),
    title TEXT NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE TABLE messages (
    id TEXT PRIMARY KEY,
    conversation_id TEXT NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
    role TEXT NOT NULL,
    content TEXT NOT NULL,
    status TEXT NOT NULL,
    created_at TEXT NOT NULL
);
CREATE INDEX messages_conversation ON messages(conversation_id, created_at);
CREATE TABLE turns (
    id TEXT PRIMARY KEY,
    conversation_id TEXT NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
    status TEXT NOT NULL,
    request_id TEXT NOT NULL UNIQUE,
    model TEXT,
    error_code TEXT
);
CREATE TABLE memories (
    id TEXT PRIMARY KEY,
    category TEXT NOT NULL,
    content TEXT NOT NULL,
    source TEXT NOT NULL,
    consent INTEGER NOT NULL CHECK (consent IN (0, 1)),
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE VIRTUAL TABLE memories_fts USING fts5(content, content='memories', content_rowid='rowid');
CREATE TRIGGER memories_insert AFTER INSERT ON memories BEGIN
    INSERT INTO memories_fts(rowid, content) VALUES (new.rowid, new.content);
END;
CREATE TRIGGER memories_delete AFTER DELETE ON memories BEGIN
    INSERT INTO memories_fts(memories_fts, rowid, content) VALUES ('delete', old.rowid, old.content);
END;
CREATE TRIGGER memories_update AFTER UPDATE ON memories BEGIN
    INSERT INTO memories_fts(memories_fts, rowid, content) VALUES ('delete', old.rowid, old.content);
    INSERT INTO memories_fts(rowid, content) VALUES (new.rowid, new.content);
END;
CREATE TABLE tasks (
    id TEXT PRIMARY KEY,
    title TEXT NOT NULL,
    notes TEXT NOT NULL DEFAULT '',
    status TEXT NOT NULL,
    due_at_utc TEXT,
    created_at TEXT NOT NULL,
    completed_at TEXT
);
CREATE INDEX tasks_due ON tasks(status, due_at_utc);
CREATE TABLE reminders (
    id TEXT PRIMARY KEY,
    task_id TEXT REFERENCES tasks(id) ON DELETE SET NULL,
    title TEXT NOT NULL,
    next_due_utc TEXT NOT NULL,
    timezone TEXT NOT NULL,
    recurrence TEXT,
    enabled INTEGER NOT NULL CHECK (enabled IN (0, 1))
);
CREATE INDEX reminders_due ON reminders(enabled, next_due_utc);
CREATE TABLE occurrences (
    id TEXT PRIMARY KEY,
    reminder_id TEXT NOT NULL REFERENCES reminders(id) ON DELETE CASCADE,
    due_at_utc TEXT NOT NULL,
    status TEXT NOT NULL,
    delivered_at TEXT,
    UNIQUE(reminder_id, due_at_utc)
);
CREATE TABLE outbox (
    id TEXT PRIMARY KEY,
    occurrence_id TEXT NOT NULL UNIQUE REFERENCES occurrences(id) ON DELETE CASCADE,
    payload TEXT NOT NULL,
    status TEXT NOT NULL,
    attempts INTEGER NOT NULL DEFAULT 0 CHECK (attempts >= 0),
    next_attempt_at TEXT
);
CREATE INDEX outbox_pending ON outbox(status, next_attempt_at);
CREATE TABLE permissions (
    scope TEXT PRIMARY KEY,
    enabled INTEGER NOT NULL CHECK (enabled IN (0, 1)),
    updated_at TEXT NOT NULL
);
CREATE TABLE usage (
    id TEXT PRIMARY KEY,
    modality TEXT NOT NULL,
    provider TEXT NOT NULL,
    model TEXT NOT NULL,
    requests INTEGER NOT NULL CHECK (requests >= 0),
    tokens INTEGER CHECK (tokens >= 0),
    cost REAL CHECK (cost >= 0),
    created_at TEXT NOT NULL
);
CREATE TABLE event_log (
    id TEXT PRIMARY KEY,
    kind TEXT NOT NULL,
    summary_redacted TEXT NOT NULL,
    expires_at TEXT NOT NULL
);
