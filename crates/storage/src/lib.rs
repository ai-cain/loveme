//! SQLite storage for the daemon.

use std::env;
use std::fs::{self, OpenOptions};
use std::io;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::{Connection, OptionalExtension, TransactionBehavior};
use sha2::{Digest, Sha256};

const INITIAL_SCHEMA: &str = include_str!("../migrations/001_initial.sql");

/// Return the XDG data directory for loveme.
pub fn data_directory() -> Result<PathBuf, String> {
    if let Some(path) = env::var_os("XDG_DATA_HOME").map(PathBuf::from) {
        if path.is_absolute() {
            return Ok(path.join("loveme"));
        }
    }
    let home = env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .ok_or_else(|| {
            "HOME must be an absolute path when XDG_DATA_HOME is unavailable".to_owned()
        })?;
    Ok(home.join(".local/share/loveme"))
}

/// Open the durable database within a private directory and apply migrations.
/// SQLite may retain old content in database pages or WAL files after logical deletion.
pub fn open(directory: &Path) -> Result<Connection, Box<dyn std::error::Error>> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(directory)?;
    let directory_metadata = fs::symlink_metadata(directory)?;
    // The effective UID identifies the user under which the daemon runs.
    let uid = unsafe { libc::geteuid() };
    if !directory_metadata.is_dir() || directory_metadata.uid() != uid {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "storage directory must be owned by the current user and must not be a symlink",
        )
        .into());
    }
    fs::set_permissions(directory, fs::Permissions::from_mode(0o700))?;
    let path = directory.join("loveme.sqlite3");
    let file = OpenOptions::new()
        .write(true)
        .create(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(&path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.uid() != uid || metadata.nlink() != 1 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "database must be a regular file owned by the current user with one link",
        )
        .into());
    }
    file.set_permissions(fs::Permissions::from_mode(0o600))?;
    let mut connection = Connection::open(path)?;
    connection.busy_timeout(Duration::from_secs(5))?;
    connection.pragma_update(None, "foreign_keys", "ON")?;
    connection.pragma_update(None, "journal_mode", "WAL")?;
    migrate(&mut connection)?;
    Ok(connection)
}

fn migrate(connection: &mut Connection) -> rusqlite::Result<()> {
    let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    transaction.execute_batch("CREATE TABLE IF NOT EXISTS schema_migrations (version INTEGER PRIMARY KEY, applied_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP);")?;
    let newest: Option<i64> =
        transaction.query_row("SELECT MAX(version) FROM schema_migrations", [], |row| {
            row.get(0)
        })?;
    if newest.is_some_and(|version| version > 9) {
        return Err(rusqlite::Error::InvalidQuery);
    }
    let applied: Option<i64> = transaction
        .query_row(
            "SELECT version FROM schema_migrations WHERE version = 1",
            [],
            |row| row.get(0),
        )
        .optional()?;
    if applied.is_none() {
        transaction.execute_batch(INITIAL_SCHEMA)?;
        transaction.execute("INSERT INTO schema_migrations(version) VALUES (1)", [])?;
    }
    transaction.execute_batch("CREATE TABLE IF NOT EXISTS chat_requests (request_id TEXT PRIMARY KEY, conversation_id TEXT NOT NULL, input TEXT NOT NULL, output TEXT NOT NULL);")?;
    transaction.execute(
        "INSERT OR IGNORE INTO schema_migrations(version) VALUES (2)",
        [],
    )?;
    transaction.execute_batch("CREATE TABLE IF NOT EXISTS task_requests (request_id TEXT PRIMARY KEY, title TEXT NOT NULL, notes TEXT NOT NULL, task_id TEXT NOT NULL);")?;
    transaction.execute(
        "INSERT OR IGNORE INTO schema_migrations(version) VALUES (3)",
        [],
    )?;
    transaction.execute_batch("CREATE TABLE IF NOT EXISTS reminder_requests (request_id TEXT PRIMARY KEY, reminder_id TEXT NOT NULL REFERENCES reminders(id), title TEXT NOT NULL, due_epoch INTEGER NOT NULL);")?;
    transaction.execute(
        "INSERT OR IGNORE INTO schema_migrations(version) VALUES (4)",
        [],
    )?;
    transaction.execute_batch("CREATE TABLE IF NOT EXISTS memory_requests (request_id TEXT PRIMARY KEY, memory_id TEXT NOT NULL);")?;
    transaction.execute(
        "INSERT OR IGNORE INTO schema_migrations(version) VALUES (5)",
        [],
    )?;
    transaction.execute_batch("CREATE TABLE IF NOT EXISTS memory_mutations (request_id TEXT PRIMARY KEY, method TEXT NOT NULL, memory_id TEXT NOT NULL, category TEXT, content TEXT, result INTEGER NOT NULL);")?;
    transaction.execute(
        "INSERT OR IGNORE INTO schema_migrations(version) VALUES (6)",
        [],
    )?;
    if newest.is_none_or(|version| version < 7) {
        let mut statement = transaction.prepare("SELECT request_id, category, content FROM memory_mutations WHERE method = 'update' AND result = 0 AND category IS NOT NULL AND content IS NOT NULL")?;
        let rows = statement
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        drop(statement);
        for (request_id, category, content) in rows {
            transaction.execute(
                "UPDATE memory_mutations SET category = NULL, content = ?2 WHERE request_id = ?1",
                rusqlite::params![request_id, memory_input_digest(&category, &content)],
            )?;
        }
        transaction.execute("INSERT INTO schema_migrations(version) VALUES (7)", [])?;
    }
    transaction.execute_batch("CREATE TABLE IF NOT EXISTS turn_messages (message_id TEXT PRIMARY KEY REFERENCES messages(id) ON DELETE CASCADE, turn_id TEXT NOT NULL REFERENCES turns(id) ON DELETE CASCADE);")?;
    transaction.execute(
        "INSERT OR IGNORE INTO schema_migrations(version) VALUES (8)",
        [],
    )?;
    if newest.is_none_or(|version| version < 9) {
        transaction.execute_batch("CREATE TABLE IF NOT EXISTS user_profile (id INTEGER PRIMARY KEY CHECK (id = 1), preferred_name TEXT, language TEXT NOT NULL DEFAULT 'auto', tone TEXT NOT NULL DEFAULT 'warm'); INSERT OR IGNORE INTO user_profile (id, preferred_name, language, tone) VALUES (1, NULL, 'auto', 'warm');")?;
        transaction.execute("INSERT INTO schema_migrations(version) VALUES (9)", [])?;
    }
    transaction.commit()
}

/// User-controlled reply preferences. These fields are sent with cloud chat context.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UserProfile {
    pub preferred_name: Option<String>,
    pub language: String,
    pub tone: String,
}

/// Return the saved user profile.
pub fn get_profile(connection: &Connection) -> rusqlite::Result<UserProfile> {
    connection.query_row(
        "SELECT preferred_name, language, tone FROM user_profile WHERE id = 1",
        [],
        |row| {
            Ok(UserProfile {
                preferred_name: row.get(0)?,
                language: row.get(1)?,
                tone: row.get(2)?,
            })
        },
    )
}

/// Save the complete user profile without changing memories or chat history.
pub fn set_profile(
    connection: &Connection,
    preferred_name: Option<&str>,
    language: &str,
    tone: &str,
) -> rusqlite::Result<()> {
    connection.execute(
        "UPDATE user_profile SET preferred_name = ?1, language = ?2, tone = ?3 WHERE id = 1",
        rusqlite::params![preferred_name, language, tone],
    )?;
    Ok(())
}

fn memory_input_digest(category: &str, content: &str) -> String {
    let mut hash = Sha256::new();
    hash.update((category.len() as u64).to_be_bytes());
    hash.update(category.as_bytes());
    hash.update(content.as_bytes());
    format!("{:x}", hash.finalize())
}

/// Schedule a single UTC reminder. Reusing an ID with different input returns None.
pub fn schedule_reminder(
    connection: &mut Connection,
    request_id: &str,
    title: &str,
    due_epoch: i64,
) -> rusqlite::Result<Option<String>> {
    let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let existing: Option<(String, String, i64)> = transaction
        .query_row(
            "SELECT reminder_id, title, due_epoch FROM reminder_requests WHERE request_id = ?1",
            [request_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()?;
    if let Some((id, old_title, old_due)) = existing {
        return Ok((old_title == title && old_due == due_epoch).then_some(id));
    }
    let id: String = transaction.query_row("INSERT INTO reminders(id, title, next_due_utc, timezone, enabled) VALUES (lower(hex(randomblob(16))), ?1, datetime(?2, 'unixepoch'), 'UTC', 1) RETURNING id", rusqlite::params![title, due_epoch], |row| row.get(0))?;
    transaction.execute(
        "INSERT INTO reminder_requests VALUES (?1, ?2, ?3, ?4)",
        rusqlite::params![request_id, id, title, due_epoch],
    )?;
    transaction.commit()?;
    Ok(Some(id))
}

/// Atomically queue due one-off reminders and disable them.
pub fn enqueue_due_reminders(
    connection: &mut Connection,
    now_epoch: i64,
) -> rusqlite::Result<usize> {
    let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    transaction.execute("INSERT OR IGNORE INTO occurrences(id, reminder_id, due_at_utc, status) SELECT lower(hex(randomblob(16))), id, next_due_utc, 'pending' FROM reminders WHERE enabled = 1 AND unixepoch(next_due_utc) <= ?1", [now_epoch])?;
    let count = transaction.execute("INSERT OR IGNORE INTO outbox(id, occurrence_id, payload, status) SELECT lower(hex(randomblob(16))), occurrences.id, reminders.title, 'pending' FROM occurrences JOIN reminders ON reminders.id = occurrences.reminder_id WHERE occurrences.status = 'pending'", [])?;
    transaction.execute(
        "UPDATE reminders SET enabled = 0 WHERE enabled = 1 AND unixepoch(next_due_utc) <= ?1",
        [now_epoch],
    )?;
    transaction.commit()?;
    Ok(count)
}

pub fn next_reminder_epoch(connection: &Connection) -> rusqlite::Result<Option<i64>> {
    connection.query_row(
        "SELECT MIN(unixepoch(next_due_utc)) FROM reminders WHERE enabled = 1",
        [],
        |row| row.get(0),
    )
}

pub fn pending_reminder_notifications(
    connection: &Connection,
    now_epoch: i64,
) -> rusqlite::Result<Vec<(String, String)>> {
    let mut statement = connection.prepare(
        "SELECT id, payload FROM outbox WHERE status = 'pending' AND (next_attempt_at IS NULL OR unixepoch(next_attempt_at) <= ?1) ORDER BY rowid LIMIT 1",
    )?;
    let rows = statement.query_map([now_epoch], |row| Ok((row.get(0)?, row.get(1)?)))?;
    rows.collect()
}

pub fn next_reminder_retry_epoch(connection: &Connection) -> rusqlite::Result<Option<i64>> {
    connection.query_row("SELECT MIN(unixepoch(next_attempt_at)) FROM outbox WHERE status = 'pending' AND next_attempt_at IS NOT NULL", [], |row| row.get(0))
}

pub fn mark_reminder_delivered(connection: &mut Connection, id: &str) -> rusqlite::Result<()> {
    let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    transaction.execute("UPDATE occurrences SET status = 'delivered', delivered_at = datetime('now') WHERE id = (SELECT occurrence_id FROM outbox WHERE id = ?1 AND status = 'pending')", [id])?;
    transaction.execute("UPDATE outbox SET status = 'delivered', attempts = attempts + 1 WHERE id = ?1 AND status = 'pending'", [id])?;
    transaction.commit()
}

pub fn record_reminder_attempt(
    connection: &Connection,
    id: &str,
    now_epoch: i64,
) -> rusqlite::Result<()> {
    connection.execute(
        "UPDATE outbox SET attempts = attempts + 1, next_attempt_at = datetime(?2 + 60, 'unixepoch') WHERE id = ?1 AND status = 'pending'",
        rusqlite::params![id, now_epoch],
    )?;
    Ok(())
}

/// Atomically append one mock conversation exchange.
pub fn append_exchange(
    connection: &mut Connection,
    request_id: &str,
    conversation_id: &str,
    input: &str,
    output: &str,
) -> rusqlite::Result<Option<String>> {
    let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let existing: Option<(String, String, String)> = transaction
        .query_row(
            "SELECT conversation_id, input, output FROM chat_requests WHERE request_id = ?1",
            [request_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()?;
    if let Some((previous_conversation, previous_input, previous_output)) = existing {
        if previous_conversation != conversation_id || previous_input != input {
            return Ok(None);
        }
        return Ok(Some(previous_output));
    }
    transaction.execute(
        "INSERT OR IGNORE INTO companions VALUES ('default', 1, '{}', datetime('now'))",
        [],
    )?;
    transaction.execute("INSERT OR IGNORE INTO conversations VALUES (?1, 'default', '', datetime('now'), datetime('now'))", [conversation_id])?;
    for (role, content) in [("user", input), ("assistant", output)] {
        transaction.execute("INSERT INTO messages VALUES (lower(hex(randomblob(16))), ?1, ?2, ?3, 'completed', datetime('now'))", rusqlite::params![conversation_id, role, content])?;
    }
    transaction.execute(
        "UPDATE conversations SET updated_at = datetime('now') WHERE id = ?1",
        [conversation_id],
    )?;
    transaction.execute(
        "INSERT INTO chat_requests VALUES (?1, ?2, ?3, ?4)",
        rusqlite::params![request_id, conversation_id, input, output],
    )?;
    transaction.commit()?;
    Ok(Some(output.to_owned()))
}

/// Return conversation messages in insertion order.
pub fn history(
    connection: &Connection,
    conversation_id: &str,
    after: i64,
) -> rusqlite::Result<Vec<(i64, String, String)>> {
    let mut statement = connection
        .prepare("SELECT rowid, role, content FROM messages WHERE conversation_id = ?1 AND rowid > ?2 ORDER BY rowid LIMIT 51")?;
    let rows = statement.query_map(rusqlite::params![conversation_id, after], |row| {
        Ok((row.get(0)?, row.get(1)?, row.get(2)?))
    })?;
    rows.collect()
}

/// Insert one task with a database-generated identifier.
pub fn create_task(
    connection: &mut Connection,
    request_id: &str,
    title: &str,
    notes: Option<&str>,
) -> rusqlite::Result<Option<String>> {
    let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let previous: Option<(String, String, String)> = transaction
        .query_row(
            "SELECT title, notes, task_id FROM task_requests WHERE request_id = ?1",
            [request_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()?;
    if let Some((previous_title, previous_notes, id)) = previous {
        return Ok(
            (previous_title == title && previous_notes == notes.unwrap_or("")).then_some(id),
        );
    }
    let id: String = transaction.query_row(
        "INSERT INTO tasks(id, title, notes, status, created_at) VALUES (lower(hex(randomblob(16))), ?1, ?2, 'pending', datetime('now')) RETURNING id",
        rusqlite::params![title, notes.unwrap_or("")], |row| row.get(0),
    )?;
    transaction.execute(
        "INSERT INTO task_requests VALUES (?1, ?2, ?3, ?4)",
        rusqlite::params![request_id, title, notes.unwrap_or(""), id],
    )?;
    transaction.commit()?;
    Ok(Some(id))
}

/// Return tasks in creation order, optionally filtered by status.
pub fn list_tasks(
    connection: &Connection,
    status: Option<loveme_tasks::TaskStatus>,
    limit: u32,
    after: i64,
) -> rusqlite::Result<Vec<(i64, loveme_tasks::Task)>> {
    let status = status.map(|s| match s {
        loveme_tasks::TaskStatus::Pending => "pending",
        loveme_tasks::TaskStatus::Completed => "completed",
    });
    let mut statement = connection.prepare("SELECT rowid, id, title, notes, status FROM tasks WHERE (?1 IS NULL OR status = ?1) AND rowid > ?2 ORDER BY rowid LIMIT ?3")?;
    let rows = statement.query_map(rusqlite::params![status, after, limit], |row| {
        let notes: String = row.get(3)?;
        let status: String = row.get(4)?;
        let status = match status.as_str() {
            "pending" => loveme_tasks::TaskStatus::Pending,
            "completed" => loveme_tasks::TaskStatus::Completed,
            _ => return Err(rusqlite::Error::InvalidQuery),
        };
        Ok((
            row.get(0)?,
            loveme_tasks::Task {
                id: row.get(1)?,
                title: row.get(2)?,
                notes: (!notes.is_empty()).then_some(notes),
                status,
            },
        ))
    })?;
    rows.collect()
}

/// Complete an existing task; repeated completion preserves its timestamp.
pub fn complete_task(connection: &Connection, id: &str) -> rusqlite::Result<bool> {
    Ok(connection.execute("UPDATE tasks SET status = 'completed', completed_at = COALESCE(completed_at, datetime('now')) WHERE id = ?1", [id])? > 0)
}

/// Create an explicit memory once per request ID. Deleted memories are never recreated on retry.
pub fn create_memory(
    connection: &mut Connection,
    request_id: &str,
    category: &str,
    content: &str,
) -> rusqlite::Result<Option<String>> {
    let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let mutation_exists: bool = transaction.query_row(
        "SELECT EXISTS(SELECT 1 FROM memory_mutations WHERE request_id = ?1)",
        [request_id],
        |row| row.get(0),
    )?;
    if mutation_exists {
        return Ok(None);
    }
    let previous: Option<String> = transaction
        .query_row(
            "SELECT memory_id FROM memory_requests WHERE request_id = ?1",
            [request_id],
            |row| row.get(0),
        )
        .optional()?;
    if let Some(id) = previous {
        let matches: bool = transaction.query_row("SELECT EXISTS(SELECT 1 FROM memories WHERE id = ?1 AND category = ?2 AND content = ?3 AND source = 'user' AND consent = 1)", rusqlite::params![id, category, content], |row| row.get(0))?;
        return Ok(matches.then_some(id));
    }
    let id: String = transaction.query_row("INSERT INTO memories (id, category, content, source, consent, created_at, updated_at) VALUES (lower(hex(randomblob(16))), ?1, ?2, 'user', 1, datetime('now'), datetime('now')) RETURNING id", rusqlite::params![category, content], |row| row.get(0))?;
    transaction.execute(
        "INSERT INTO memory_requests VALUES (?1, ?2)",
        rusqlite::params![request_id, id],
    )?;
    transaction.commit()?;
    Ok(Some(id))
}

/// Return explicit memory values in insertion order.
pub fn list_memories(
    connection: &Connection,
    after: i64,
) -> rusqlite::Result<Vec<(i64, loveme_memory::Memory)>> {
    let mut statement = connection.prepare("SELECT rowid, id, category, content, source, consent FROM memories WHERE rowid > ?1 ORDER BY rowid LIMIT 51")?;
    let rows = statement.query_map([after], |row| {
        Ok((
            row.get(0)?,
            loveme_memory::Memory {
                id: row.get(1)?,
                category: row.get(2)?,
                content: row.get(3)?,
                source: row.get(4)?,
                consent: row.get(5)?,
            },
        ))
    })?;
    rows.collect()
}

pub fn update_memory(
    connection: &mut Connection,
    request_id: &str,
    id: &str,
    category: &str,
    content: &str,
) -> rusqlite::Result<Option<bool>> {
    let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let exists: bool = transaction.query_row(
        "SELECT EXISTS(SELECT 1 FROM memory_requests WHERE request_id = ?1)",
        [request_id],
        |row| row.get(0),
    )?;
    if exists {
        return Ok(None);
    }
    let previous = transaction.query_row("SELECT method, memory_id, category, content, result FROM memory_mutations WHERE request_id = ?1", [request_id], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, Option<String>>(2)?, row.get::<_, Option<String>>(3)?, row.get::<_, bool>(4)?))).optional()?;
    if let Some((method, previous_id, previous_category, previous_content, result)) = previous {
        if !result && previous_category.is_none() {
            let digest = memory_input_digest(category, content);
            return Ok((method == "update"
                && previous_id == id
                && previous_content.as_deref() == Some(digest.as_str()))
            .then_some(false));
        }
        return Ok((method == "update"
            && previous_id == id
            && previous_category.as_deref() == Some(category)
            && previous_content.as_deref() == Some(content))
        .then_some(result));
    }
    let result = transaction.execute("UPDATE memories SET category = ?2, content = ?3, updated_at = datetime('now') WHERE id = ?1", rusqlite::params![id, category, content])? > 0;
    if result {
        transaction.execute("UPDATE memory_mutations SET category = NULL, content = NULL WHERE method = 'update' AND memory_id = ?1", [id])?;
    }
    let digest = (!result).then(|| memory_input_digest(category, content));
    transaction.execute(
        "INSERT INTO memory_mutations VALUES (?1, 'update', ?2, ?3, ?4, ?5)",
        rusqlite::params![
            request_id,
            id,
            result.then_some(category),
            digest.as_deref().unwrap_or(content),
            result
        ],
    )?;
    transaction.commit()?;
    Ok(Some(result))
}

pub fn delete_memory(
    connection: &mut Connection,
    request_id: &str,
    id: &str,
) -> rusqlite::Result<Option<bool>> {
    let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let exists: bool = transaction.query_row(
        "SELECT EXISTS(SELECT 1 FROM memory_requests WHERE request_id = ?1)",
        [request_id],
        |row| row.get(0),
    )?;
    if exists {
        return Ok(None);
    }
    let previous: Option<(String, String, bool)> = transaction
        .query_row(
            "SELECT method, memory_id, result FROM memory_mutations WHERE request_id = ?1",
            [request_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()?;
    if let Some((method, previous_id, result)) = previous {
        return Ok((method == "delete" && previous_id == id).then_some(result));
    }
    let result = transaction.execute("DELETE FROM memories WHERE id = ?1", [id])? > 0;
    transaction.execute("UPDATE memory_mutations SET category = NULL, content = NULL WHERE method = 'update' AND memory_id = ?1", [id])?;
    transaction.execute(
        "INSERT INTO memory_mutations VALUES (?1, 'delete', ?2, NULL, NULL, ?3)",
        rusqlite::params![request_id, id, result],
    )?;
    transaction.commit()?;
    Ok(Some(result))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn missing_memory_updates_store_digests_and_upgrade_old_receipts() {
        let directory = env::temp_dir().join(format!(
            "loveme-memory-receipts-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let mut connection = open(&directory).unwrap();
        assert_eq!(
            update_memory(
                &mut connection,
                "missing",
                "absent",
                "private-category",
                "private-content"
            )
            .unwrap(),
            Some(false)
        );
        assert_eq!(
            update_memory(
                &mut connection,
                "missing",
                "absent",
                "private-category",
                "private-content"
            )
            .unwrap(),
            Some(false)
        );
        assert_eq!(
            update_memory(
                &mut connection,
                "missing",
                "absent",
                "private-category",
                "different"
            )
            .unwrap(),
            None
        );
        let receipt: (Option<String>, String) = connection
            .query_row(
                "SELECT category, content FROM memory_mutations WHERE request_id = 'missing'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(receipt.0, None);
        assert_ne!(receipt.1, "private-content");
        connection.execute("INSERT INTO memory_mutations VALUES ('old', 'update', 'absent', 'legacy-category', 'legacy-content', 0)", []).unwrap();
        connection
            .execute("DELETE FROM schema_migrations WHERE version >= 7", [])
            .unwrap();
        drop(connection);
        let mut connection = open(&directory).unwrap();
        let receipt: (Option<String>, String) = connection
            .query_row(
                "SELECT category, content FROM memory_mutations WHERE request_id = 'old'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(receipt.0, None);
        assert_ne!(receipt.1, "legacy-content");
        assert_eq!(
            update_memory(
                &mut connection,
                "old",
                "absent",
                "legacy-category",
                "legacy-content"
            )
            .unwrap(),
            Some(false)
        );
        drop(connection);
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn reminders_are_enqueued_once_and_survive_reopening() {
        let directory =
            env::temp_dir().join(format!("loveme-reminders-test-{}", std::process::id()));
        let mut connection = open(&directory).unwrap();
        let id = schedule_reminder(&mut connection, "request-1", "Break", 100)
            .unwrap()
            .unwrap();
        assert_eq!(
            schedule_reminder(&mut connection, "request-1", "Break", 100).unwrap(),
            Some(id.clone())
        );
        assert!(
            schedule_reminder(&mut connection, "request-1", "Other", 100)
                .unwrap()
                .is_none()
        );
        assert_eq!(enqueue_due_reminders(&mut connection, 99).unwrap(), 0);
        assert_eq!(enqueue_due_reminders(&mut connection, 100).unwrap(), 1);
        assert_eq!(enqueue_due_reminders(&mut connection, 101).unwrap(), 0);
        drop(connection);
        let mut connection = open(&directory).unwrap();
        let pending = pending_reminder_notifications(&connection, 101).unwrap();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].1, "Break");
        mark_reminder_delivered(&mut connection, &pending[0].0).unwrap();
        assert!(pending_reminder_notifications(&connection, 101)
            .unwrap()
            .is_empty());
        drop(connection);
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn rejects_symlinked_directory_and_database() {
        use std::os::unix::fs::symlink;
        let base = env::temp_dir().join(format!(
            "loveme-storage-links-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(base.join("target")).unwrap();
        symlink(base.join("target"), base.join("link")).unwrap();
        assert!(open(&base.join("link")).is_err());
        fs::write(base.join("target-file"), b"untouched").unwrap();
        symlink(base.join("target-file"), base.join("target/loveme.sqlite3")).unwrap();
        assert!(open(&base.join("target")).is_err());
        assert_eq!(fs::read(base.join("target-file")).unwrap(), b"untouched");
        fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn rejects_newer_schema() {
        let mut connection = Connection::open_in_memory().unwrap();
        connection.execute_batch("CREATE TABLE schema_migrations (version INTEGER PRIMARY KEY, applied_at TEXT NOT NULL); INSERT INTO schema_migrations VALUES (10, '2026');").unwrap();
        assert!(migrate(&mut connection).is_err());
        let count: i64 = connection
            .query_row("SELECT count(*) FROM schema_migrations", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(count, 1);
    }

    #[test]
    fn persists_and_migrates_once() {
        let directory = env::temp_dir().join(format!(
            "loveme-storage-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let connection = open(&directory).unwrap();
        connection.execute("INSERT INTO memories VALUES ('1', 'preference', 'hello world', 'user', 1, '2026', '2026')", []).unwrap();
        drop(connection);
        let connection = open(&directory).unwrap();
        let count: i64 = connection
            .query_row(
                "SELECT count(*) FROM memories_fts WHERE memories_fts MATCH 'hello'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(count, 1);
        let versions: i64 = connection
            .query_row("SELECT count(*) FROM schema_migrations", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(versions, 9);
        assert_eq!(
            fs::metadata(&directory).unwrap().permissions().mode() & 0o777,
            0o700
        );
        assert_eq!(
            fs::metadata(directory.join("loveme.sqlite3"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
        drop(connection);
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn profile_persists_and_can_be_cleared_without_touching_memories() {
        let directory = env::temp_dir().join(format!(
            "loveme-profile-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let mut connection = open(&directory).unwrap();
        create_memory(&mut connection, "memory", "preference", "likes tea").unwrap();
        assert_eq!(
            get_profile(&connection).unwrap(),
            UserProfile {
                preferred_name: None,
                language: "auto".into(),
                tone: "warm".into()
            }
        );
        set_profile(&connection, Some("Luna"), "es", "playful").unwrap();
        assert_eq!(
            get_profile(&connection).unwrap(),
            UserProfile {
                preferred_name: Some("Luna".into()),
                language: "es".into(),
                tone: "playful".into()
            }
        );
        drop(connection);

        let connection = open(&directory).unwrap();
        assert_eq!(
            get_profile(&connection).unwrap(),
            UserProfile {
                preferred_name: Some("Luna".into()),
                language: "es".into(),
                tone: "playful".into()
            }
        );
        let memories = list_memories(&connection, 0).unwrap();
        assert_eq!(memories.len(), 1);
        assert_eq!(memories[0].1.content, "likes tea");
        set_profile(&connection, None, "en", "direct").unwrap();
        assert_eq!(
            get_profile(&connection).unwrap(),
            UserProfile {
                preferred_name: None,
                language: "en".into(),
                tone: "direct".into()
            }
        );
        drop(connection);
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn profile_migration_keeps_existing_memories() {
        let directory = env::temp_dir().join(format!(
            "loveme-profile-migration-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let mut connection = open(&directory).unwrap();
        create_memory(&mut connection, "memory", "preference", "likes tea").unwrap();
        connection
            .execute_batch(
                "DROP TABLE user_profile; DELETE FROM schema_migrations WHERE version = 9;",
            )
            .unwrap();
        drop(connection);

        let connection = open(&directory).unwrap();
        assert_eq!(
            get_profile(&connection).unwrap(),
            UserProfile {
                preferred_name: None,
                language: "auto".into(),
                tone: "warm".into()
            }
        );
        let memories = list_memories(&connection, 0).unwrap();
        assert_eq!(memories.len(), 1);
        assert_eq!(memories[0].1.content, "likes tea");
        let versions: i64 = connection
            .query_row(
                "SELECT count(*) FROM schema_migrations WHERE version = 9",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(versions, 1);
        drop(connection);
        fs::remove_dir_all(directory).unwrap();
    }
}
