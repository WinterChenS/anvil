//! SQLite ledger.
//!
//! Five tables, append-only for events and messages:
//! * `sessions` — the index the history panel reads;
//! * `projects` — the directory index those sessions group by;
//! * `messages` — what the UI renders;
//! * `runs` — one row per turn, with its terminal state;
//! * `events` — every adapter event, in `seq` order, kept for evidence.
//!
//! `seq` is allocated inside the same transaction that inserts the row, so two
//! writers cannot produce the same sequence number for one session.

use std::path::Path;

use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

use crate::error::{Error, Result};
use crate::memory::{Memory, MemoryDraft, MemoryPatch, MemorySettings};
use crate::model::{
    AgentRun, EventKind, Message, ProjectSummary, Role, Run, RunEvent, RunStatus, SessionPage,
    SessionQuery, SessionStatus, SessionSummary,
};

/// One row to insert into `sessions`.
#[derive(Debug, Clone, Default)]
pub struct NewSession<'a> {
    pub id: &'a str,
    pub runtime_id: &'a str,
    pub title: &'a str,
    pub model: &'a str,
    pub project_path: &'a str,
    /// Parent session when this one is a branch; empty otherwise.
    pub parent_id: &'a str,
    /// `seq` in the parent the branch was taken at; `0` without a parent.
    pub branch_at: i64,
    pub allow_tools: bool,
    pub tools: &'a [String],
    /// Agent persona the session runs with; all of it is resolved at open time
    /// and stored, so a resumed turn does not depend on the page's current
    /// state.
    pub agent_id: &'a str,
    pub thinking: &'a str,
    pub system_prompt: &'a str,
    pub append_prompt: &'a str,
    pub skills: &'a [String],
    pub at: &'a str,
}

/// The persona a session was opened with, as the adapter needs it on every
/// turn. A resumed turn uses this, not the agent page's current values.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SessionPersona {
    pub agent_id: String,
    pub thinking: String,
    pub system_prompt: String,
    pub append_prompt: String,
    /// Absolute or project-relative skill paths.
    pub skills: Vec<String>,
}

/// One row of the memory table as the UI sees it.
fn read_memory(row: &rusqlite::Row<'_>) -> rusqlite::Result<Memory> {
    Ok(Memory {
        id: row.get(0)?,
        scope: row.get(1)?,
        session_id: row.get(2)?,
        session_title: row.get(3)?,
        agent_id: row.get(4)?,
        kind: row.get(5)?,
        text: row.get(6)?,
        source: row.get(7)?,
        pinned: row.get::<_, i64>(8)? != 0,
        enabled: row.get::<_, i64>(9)? != 0,
        created_at: row.get(10)?,
        updated_at: row.get(11)?,
    })
}

/// Whether the ledger should record a conclusion for the session that just
/// answered. Read inside the message transaction: the switch is a setting, and a
/// setting read from a stale cache would keep recording after the user said no.
fn record_sessions(connection: &Connection) -> bool {
    connection
        .query_row(
            "SELECT value FROM memory_settings WHERE key = 'recordSessions'",
            [],
            |row| row.get::<_, String>(0),
        )
        .map(|value| value != "0")
        .unwrap_or(true)
}

/// Session conclusions keep the memory normalization but allow a little more
/// room than a hand-written user memory (the host already redacts to 600).
const SESSION_CONCLUSION_MAX_CHARS: usize = 600;

fn conclusion_text(text: &str) -> String {
    let flat = text.replace(['\r', '\n'], " ");
    flat.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(SESSION_CONCLUSION_MAX_CHARS)
        .collect()
}

/// One conclusion row per conversation. Returns whether a row was written:
/// a user-edited (`source='manual'`) row is left alone.
fn upsert_session_conclusion(
    connection: &Connection,
    session_id: &str,
    agent_id: &str,
    body: &str,
    at: &str,
) -> Result<bool> {
    let changed = connection.execute(
        "INSERT INTO memories (id, scope, session_id, agent_id, kind, text, source, pinned, enabled, created_at, updated_at)
         VALUES (?1, 'session', ?2, ?3, 'conclusion', ?4, 'session', 0, 1, ?5, ?5)
         ON CONFLICT(id) DO UPDATE SET text = excluded.text, updated_at = excluded.updated_at
         WHERE memories.source = 'session'",
        params![
            format!("session-memory:{session_id}"),
            session_id,
            agent_id,
            body,
            at
        ],
    )?;
    Ok(changed > 0)
}

/// Open ledger handle. One connection, used behind the host's mutex.
pub struct Store {
    connection: Connection,
}

impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let connection = Connection::open(path)?;
        Self::prepare(connection)
    }

    pub fn open_in_memory() -> Result<Self> {
        Self::prepare(Connection::open_in_memory()?)
    }

    fn prepare(connection: Connection) -> Result<Self> {
        // Several connections write this file: the host's short lifecycle ops,
        // one per running turn, the scheduler's claims, and the reader side of
        // schedule writes. The timeout is installed before the journal-mode
        // pragma because that pragma can need a lock, and a turn that is
        // already writing must delay this open instead of failing it with
        // SQLITE_BUSY.
        connection.busy_timeout(std::time::Duration::from_secs(5))?;
        connection.pragma_update(None, "journal_mode", "WAL")?;
        connection.pragma_update(None, "foreign_keys", "ON")?;
        let fts_existed = table_exists(&connection, "messages_fts")?;
        connection.execute_batch(
            "CREATE TABLE IF NOT EXISTS sessions (
                id TEXT PRIMARY KEY,
                runtime_id TEXT NOT NULL,
                title TEXT NOT NULL,
                status TEXT NOT NULL,
                native_id TEXT NOT NULL DEFAULT '',
                model TEXT NOT NULL DEFAULT '',
                project_path TEXT NOT NULL DEFAULT '',
                parent_id TEXT NOT NULL DEFAULT '',
                branch_at INTEGER NOT NULL DEFAULT 0,
                allow_tools INTEGER NOT NULL DEFAULT 0,
                tools TEXT NOT NULL DEFAULT '',
                agent_id TEXT NOT NULL DEFAULT '',
                thinking TEXT NOT NULL DEFAULT '',
                system_prompt TEXT NOT NULL DEFAULT '',
                append_prompt TEXT NOT NULL DEFAULT '',
                skills TEXT NOT NULL DEFAULT '',
                pinned INTEGER NOT NULL DEFAULT 0,
                archived INTEGER NOT NULL DEFAULT 0,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL,
                preview TEXT NOT NULL DEFAULT '',
                message_count INTEGER NOT NULL DEFAULT 0
            );
            CREATE TABLE IF NOT EXISTS messages (
                id TEXT PRIMARY KEY,
                session_id TEXT NOT NULL,
                run_id TEXT,
                role TEXT NOT NULL,
                text TEXT NOT NULL,
                seq INTEGER NOT NULL,
                created_at TEXT NOT NULL,
                meta TEXT,
                UNIQUE (session_id, seq),
                FOREIGN KEY (session_id) REFERENCES sessions (id) ON DELETE CASCADE
            );
            CREATE TABLE IF NOT EXISTS runs (
                id TEXT PRIMARY KEY,
                session_id TEXT NOT NULL,
                status TEXT NOT NULL,
                started_at TEXT NOT NULL,
                ended_at TEXT,
                error TEXT,
                prompt TEXT NOT NULL,
                FOREIGN KEY (session_id) REFERENCES sessions (id) ON DELETE CASCADE
            );
            CREATE TABLE IF NOT EXISTS events (
                session_id TEXT NOT NULL,
                run_id TEXT NOT NULL,
                seq INTEGER NOT NULL,
                kind TEXT NOT NULL,
                at TEXT NOT NULL,
                payload TEXT NOT NULL,
                PRIMARY KEY (session_id, seq),
                FOREIGN KEY (session_id) REFERENCES sessions (id) ON DELETE CASCADE
            );
            CREATE INDEX IF NOT EXISTS sessions_order ON sessions (pinned DESC, updated_at DESC, id DESC);
            CREATE INDEX IF NOT EXISTS messages_order ON messages (session_id, seq);
            -- Trigram index over message text only. External content keeps the
            -- ledger as the source of truth; triggers below mirror every insert,
            -- delete and update, and opening an old ledger backfills it once.
            CREATE VIRTUAL TABLE IF NOT EXISTS messages_fts USING fts5(
                text,
                content='messages',
                tokenize='trigram'
            );
            CREATE TABLE IF NOT EXISTS projects (
                path TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                added_at TEXT NOT NULL,
                last_used_at TEXT NOT NULL
            );
            -- Memory: what the app is allowed to remember. `scope='user'` rows are
            -- injected into every turn; `scope='session'` rows are one conclusion
            -- per conversation, kept for the user to review or promote.
            CREATE TABLE IF NOT EXISTS memories (
                id TEXT PRIMARY KEY,
                scope TEXT NOT NULL,
                session_id TEXT NOT NULL DEFAULT '',
                agent_id TEXT NOT NULL DEFAULT '',
                kind TEXT NOT NULL,
                text TEXT NOT NULL,
                source TEXT NOT NULL,
                pinned INTEGER NOT NULL DEFAULT 0,
                enabled INTEGER NOT NULL DEFAULT 1,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS memories_order ON memories (scope, pinned DESC, updated_at DESC, id DESC);
            CREATE INDEX IF NOT EXISTS memories_session ON memories (session_id);
            CREATE TABLE IF NOT EXISTS memory_settings (
                key TEXT PRIMARY KEY,
                value TEXT NOT NULL
            );",
        )?;
        if !fts_existed {
            // Existing ledgers carry messages but no search index yet.
            connection.execute_batch(
                "INSERT INTO messages_fts (rowid, text) SELECT rowid, text FROM messages",
            )?;
        }
        // Databases written before the branch columns existed are still valid
        // history; add the columns instead of refusing to open them.
        ensure_column(
            &connection,
            "sessions",
            "parent_id",
            "TEXT NOT NULL DEFAULT ''",
        )?;
        ensure_column(
            &connection,
            "sessions",
            "branch_at",
            "INTEGER NOT NULL DEFAULT 0",
        )?;
        // A session opened before the agent page grew a persona has no persona.
        // Adding the columns keeps that history readable: the turn falls back to
        // the runtime's own defaults, exactly as it ran back then.
        for (column, declaration) in [
            ("agent_id", "TEXT NOT NULL DEFAULT ''"),
            ("thinking", "TEXT NOT NULL DEFAULT ''"),
            ("system_prompt", "TEXT NOT NULL DEFAULT ''"),
            ("append_prompt", "TEXT NOT NULL DEFAULT ''"),
            ("skills", "TEXT NOT NULL DEFAULT ''"),
        ] {
            ensure_column(&connection, "sessions", column, declaration)?;
        }
        // Existing ledgers predate the denormalized message count. Add the
        // column and backfill it once; the triggers below maintain it afterwards.
        let count_column_missing = !column_exists(&connection, "sessions", "message_count")?;
        ensure_column(
            &connection,
            "sessions",
            "message_count",
            "INTEGER NOT NULL DEFAULT 0",
        )?;
        if count_column_missing {
            connection.execute_batch(
                "UPDATE sessions SET message_count = (
                    SELECT COUNT(*) FROM messages m WHERE m.session_id = sessions.id
                 )",
            )?;
        }
        connection.execute_batch(
            "CREATE INDEX IF NOT EXISTS sessions_project ON sessions (project_path, updated_at DESC);
             -- The history list filters archived rows and orders by pinned,
             -- updated_at and id; one composite index covers the page and the
             -- total count without a table scan.
             CREATE INDEX IF NOT EXISTS sessions_archive_order
                 ON sessions (archived, pinned DESC, updated_at DESC, id DESC);
             -- Observability reads filter events by kind and time, aggregate one
             -- run's events by kind, and list recent runs by start time. The
             -- workbench's recent-artifact read asks for one session's latest
             -- tool calls, which uses the session/kind/seq index. These indexes
             -- are created on every open so older ledgers get them too without a
             -- destructive migration.
             CREATE INDEX IF NOT EXISTS events_kind_at ON events (kind, at);
             CREATE INDEX IF NOT EXISTS events_run_kind ON events (run_id, kind);
             CREATE INDEX IF NOT EXISTS events_session_kind ON events (session_id, kind, seq);
             CREATE INDEX IF NOT EXISTS runs_started ON runs (started_at DESC);
             -- De-normalized message counts and the trigram search index are
             -- maintained by triggers so every write path stays in sync:
             -- appends, compaction's delete+insert, forks and session deletes.
             -- delete_session removes messages explicitly so the index is cleaned
             -- even on a SQLite build where the foreign-key cascade skips triggers.
             CREATE TRIGGER IF NOT EXISTS messages_count_insert AFTER INSERT ON messages BEGIN
                 UPDATE sessions SET message_count = message_count + 1 WHERE id = NEW.session_id;
             END;
             CREATE TRIGGER IF NOT EXISTS messages_count_delete AFTER DELETE ON messages BEGIN
                 UPDATE sessions SET message_count = message_count - 1 WHERE id = OLD.session_id;
             END;
             CREATE TRIGGER IF NOT EXISTS messages_count_update
             AFTER UPDATE OF session_id ON messages BEGIN
                 UPDATE sessions SET message_count = message_count - 1 WHERE id = OLD.session_id;
                 UPDATE sessions SET message_count = message_count + 1 WHERE id = NEW.session_id;
             END;
             CREATE TRIGGER IF NOT EXISTS messages_fts_insert AFTER INSERT ON messages BEGIN
                 INSERT INTO messages_fts (rowid, text) VALUES (NEW.rowid, NEW.text);
             END;
             CREATE TRIGGER IF NOT EXISTS messages_fts_delete AFTER DELETE ON messages BEGIN
                 INSERT INTO messages_fts (messages_fts, rowid, text)
                 VALUES ('delete', OLD.rowid, OLD.text);
             END;
             CREATE TRIGGER IF NOT EXISTS messages_fts_update
             AFTER UPDATE OF text ON messages BEGIN
                 INSERT INTO messages_fts (messages_fts, rowid, text)
                 VALUES ('delete', OLD.rowid, OLD.text);
                 INSERT INTO messages_fts (rowid, text) VALUES (NEW.rowid, NEW.text);
             END;",
        )?;
        Ok(Self { connection })
    }

    // ---- sessions -------------------------------------------------------

    pub fn create_session(&mut self, new: &NewSession<'_>) -> Result<()> {
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        transaction.execute(
            "INSERT INTO sessions (id, runtime_id, title, status, native_id, model, project_path,
                                   parent_id, branch_at, allow_tools, tools, pinned, archived,
                                   agent_id, thinking, system_prompt, append_prompt, skills,
                                   created_at, updated_at, preview)
             VALUES (?1, ?2, ?3, 'idle', '', ?4, ?5, ?6, ?7, ?8, ?9, 0, 0,
                     ?11, ?12, ?13, ?14, ?15, ?10, ?10, '')",
            params![
                new.id,
                new.runtime_id,
                new.title,
                new.model,
                // The directory is the grouping key: store it without stray
                // whitespace so a query for the same project always matches.
                new.project_path.trim(),
                new.parent_id,
                new.branch_at,
                i64::from(new.allow_tools),
                new.tools.join(","),
                new.at,
                new.agent_id.trim(),
                new.thinking.trim(),
                new.system_prompt,
                new.append_prompt,
                new.skills.join("\n"),
            ],
        )?;
        // The project index is written in the same transaction as the session
        // that justifies it, so a project can never exist without a session and
        // a session can never be missing from a project.
        if !new.project_path.trim().is_empty() {
            transaction.execute(
                "INSERT INTO projects (path, name, added_at, last_used_at) VALUES (?1, ?2, ?3, ?3)
                 ON CONFLICT (path) DO UPDATE SET last_used_at = excluded.last_used_at",
                params![
                    new.project_path.trim(),
                    project_name(new.project_path),
                    new.at
                ],
            )?;
        }
        transaction.commit()?;
        Ok(())
    }

    pub fn set_native_id(&mut self, id: &str, native_id: &str, at: &str) -> Result<()> {
        let changed = self.connection.execute(
            "UPDATE sessions SET native_id = ?2, updated_at = ?3 WHERE id = ?1",
            params![id, native_id, at],
        )?;
        expect_one(changed, "session", id)
    }

    /// Retarget a session to another model of the same runtime. The runtime's
    /// own transcript stays; every later turn is spawned with this model.
    pub fn set_model(&mut self, id: &str, model: &str, at: &str) -> Result<()> {
        let changed = self.connection.execute(
            "UPDATE sessions SET model = ?2, updated_at = ?3 WHERE id = ?1",
            params![id, model, at],
        )?;
        expect_one(changed, "session", id)
    }

    /// Group a session under another project, or drop the grouping entirely.
    ///
    /// Nothing on disk is touched: a project is a key in the ledger, so
    /// detaching only removes the reference and leaves the folder — and every
    /// other conversation in it — exactly as it was. The project row retires
    /// when the last conversation leaves it, the same way deleting a session
    /// retires a project that would otherwise list an empty folder forever.
    pub fn set_project(&mut self, id: &str, project: &str, at: &str) -> Result<()> {
        let next = project.trim();
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let previous: Option<String> = transaction
            .query_row(
                "SELECT project_path FROM sessions WHERE id = ?1",
                params![id],
                |row| row.get(0),
            )
            .optional()?;
        let Some(previous) = previous else {
            return Err(Error::NotFound(format!("session {id:?}")));
        };
        transaction.execute(
            "UPDATE sessions SET project_path = ?2, updated_at = ?3 WHERE id = ?1",
            params![id, next, at],
        )?;
        if !next.is_empty() {
            transaction.execute(
                "INSERT INTO projects (path, name, added_at, last_used_at) VALUES (?1, ?2, ?3, ?3)
                 ON CONFLICT (path) DO UPDATE SET last_used_at = excluded.last_used_at",
                params![next, project_name(next), at],
            )?;
        }
        let previous = previous.trim();
        if !previous.is_empty() && previous != next {
            transaction.execute(
                "DELETE FROM projects WHERE path = ?1
                 AND NOT EXISTS (SELECT 1 FROM sessions WHERE project_path = ?1)",
                params![previous],
            )?;
        }
        transaction.commit()?;
        Ok(())
    }

    /// Remove a workspace binding: detach every conversation filed under it
    /// and retire the project row. Nothing on disk is touched — the folder and
    /// every file in it stay exactly where they were.
    pub fn unbind_project(&mut self, path: &str, at: &str) -> Result<usize> {
        let path = path.trim();
        if path.is_empty() {
            return Err(Error::Rejected("a project path must not be empty".into()));
        }
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let changed = transaction.execute(
            "UPDATE sessions SET project_path = '', updated_at = ?2 WHERE project_path = ?1",
            params![path, at],
        )?;
        transaction.execute("DELETE FROM projects WHERE path = ?1", params![path])?;
        transaction.commit()?;
        Ok(changed)
    }

    pub fn set_status(&mut self, id: &str, status: SessionStatus, at: &str) -> Result<()> {
        let changed = self.connection.execute(
            "UPDATE sessions SET status = ?2, updated_at = ?3 WHERE id = ?1",
            params![id, status.as_str(), at],
        )?;
        expect_one(changed, "session", id)
    }

    pub fn rename_session(&mut self, id: &str, title: &str, at: &str) -> Result<()> {
        let changed = self.connection.execute(
            "UPDATE sessions SET title = ?2, updated_at = ?3 WHERE id = ?1",
            params![id, title, at],
        )?;
        expect_one(changed, "session", id)
    }

    /// Sessions whose title is exactly `title`, paired with the persona slug
    /// they run and the first thing the user said in them (empty when nothing
    /// was ever said).
    ///
    /// A conversation used to be named after the persona that opened it, so
    /// every chat of one agent read the same in the sidebar. The host uses this
    /// to name those rows after their opening prompt instead.
    pub fn sessions_titled(&self, title: &str) -> Result<Vec<(String, String, String)>> {
        let mut statement = self.connection.prepare(
            "SELECT s.id, s.agent_id, COALESCE((
                 SELECT TRIM(m.text) FROM messages m
                 WHERE m.session_id = s.id AND m.role = 'user'
                 ORDER BY m.seq LIMIT 1
             ), '')
             FROM sessions s
             WHERE TRIM(s.title) = ?1",
        )?;
        let rows = statement
            .query_map(params![title.trim()], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                ))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn set_pinned(&mut self, id: &str, pinned: bool, at: &str) -> Result<()> {
        let changed = self.connection.execute(
            "UPDATE sessions SET pinned = ?2, updated_at = ?3 WHERE id = ?1",
            params![id, i64::from(pinned), at],
        )?;
        expect_one(changed, "session", id)
    }

    pub fn set_archived(&mut self, id: &str, archived: bool, at: &str) -> Result<()> {
        let status = if archived {
            SessionStatus::Archived
        } else {
            SessionStatus::Idle
        };
        let changed = self.connection.execute(
            "UPDATE sessions SET archived = ?2, status = ?3, updated_at = ?4 WHERE id = ?1",
            params![id, i64::from(archived), status.as_str(), at],
        )?;
        expect_one(changed, "session", id)
    }

    pub fn delete_session(&mut self, id: &str) -> Result<()> {
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let project_path: Option<String> = transaction
            .query_row(
                "SELECT project_path FROM sessions WHERE id = ?1",
                params![id],
                |row| row.get(0),
            )
            .optional()?;
        // Delete the transcript explicitly instead of relying on the foreign
        // key cascade, so the maintenance triggers always clean the FTS index.
        transaction.execute(
            "DELETE FROM messages WHERE session_id = ?1",
            params![id],
        )?;
        let changed = transaction.execute("DELETE FROM sessions WHERE id = ?1", params![id])?;
        if changed == 0 {
            return Err(Error::NotFound(format!("session {id:?}")));
        }
        // Deleting the last session of a project retires the project row too;
        // otherwise the history panel would list an empty folder forever.
        if let Some(path) = project_path.filter(|path| !path.trim().is_empty()) {
            transaction.execute(
                "DELETE FROM projects WHERE path = ?1
                 AND NOT EXISTS (SELECT 1 FROM sessions WHERE project_path = ?1)",
                params![path],
            )?;
        }
        transaction.commit()?;
        Ok(())
    }

    /// The ledger id behind a runtime's own session id.
    ///
    /// A background worker is filed under the runtime id it was started from,
    /// so the host has to translate it back before it can wake a conversation.
    pub fn session_id_by_native(&self, native_id: &str) -> Result<Option<String>> {
        if native_id.trim().is_empty() {
            return Ok(None);
        }
        Ok(self
            .connection
            .query_row(
                "SELECT id FROM sessions WHERE native_id = ?1 LIMIT 1",
                params![native_id],
                |row| row.get::<_, String>(0),
            )
            .optional()?)
    }

    pub fn session(&self, id: &str) -> Result<SessionSummary> {
        self.connection
            .query_row(
                &format!("{SESSION_SELECT} WHERE s.id = ?1"),
                params![id],
                map_session,
            )
            .optional()?
            .ok_or_else(|| Error::NotFound(format!("session {id:?}")))
    }

    /// The persona a session was opened with.
    ///
    /// Kept out of [`SessionSummary`] on purpose: the history list returns
    /// dozens of rows and none of them need a full system prompt.
    pub fn persona(&self, id: &str) -> Result<SessionPersona> {
        let (agent_id, thinking, system_prompt, append_prompt, skills): (
            String,
            String,
            String,
            String,
            String,
        ) = self
            .connection
            .query_row(
                "SELECT agent_id, thinking, system_prompt, append_prompt, skills
                 FROM sessions WHERE id = ?1",
                params![id],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                    ))
                },
            )
            .optional()?
            .ok_or_else(|| Error::NotFound(format!("session {id:?}")))?;
        Ok(SessionPersona {
            agent_id,
            thinking,
            system_prompt,
            append_prompt,
            skills: skills
                .lines()
                .filter(|line| !line.trim().is_empty())
                .map(str::to_string)
                .collect(),
        })
    }

    /// Recent conclusions of one agent, for cross-session memory.
    ///
    /// Only the stored previews are read: injecting whole transcripts would
    /// invent context the user never approved. A session with no assistant text
    /// contributes nothing.
    /// Recall for one agent: how its newest conversations ended.
    ///
    /// `names` carries every id the ledger may have stored for it. `open` writes
    /// the agent's *slug* onto the session while the catalog is read by *id*, and
    /// a chat started from the model picker stores the empty id when it runs the
    /// built-in agent — passing only one of them silently found nothing, which is
    /// why this switch looked broken.
    pub fn agent_memory(&self, names: &[&str], limit: usize) -> Result<Vec<(String, String)>> {
        let mut wanted: Vec<&str> = Vec::new();
        for name in names {
            if !wanted.contains(name) {
                wanted.push(name);
            }
        }
        if wanted.is_empty() || limit == 0 {
            return Ok(Vec::new());
        }
        let marks = vec!["?"; wanted.len()].join(", ");
        let sql = format!(
            "SELECT title, preview FROM sessions
             WHERE agent_id IN ({marks}) AND TRIM(preview) <> ''
             ORDER BY updated_at DESC, id DESC LIMIT ?{}",
            wanted.len() + 1
        );
        let mut statement = self.connection.prepare(&sql)?;
        let mut args: Vec<&dyn rusqlite::ToSql> = wanted.iter().map(|n| n as &dyn rusqlite::ToSql).collect();
        let limit = limit as i64;
        args.push(&limit);
        let rows = statement.query_map(rusqlite::params_from_iter(args), |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }

    // ---- memory ---------------------------------------------------------

    /// Memory rows, pinned first then newest, optionally narrowed by scope and
    /// a substring. The page renders exactly these rows; injection reads the
    /// same ones, so nothing reaches the model that the list does not show.
    pub fn memories(&self, scope: Option<&str>, query: Option<&str>) -> Result<Vec<Memory>> {
        let needle = query
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(|value| format!("%{}%", value.replace('%', "\\%")));
        let mut statement = self.connection.prepare(
            "SELECT m.id, m.scope, m.session_id, COALESCE(s.title, ''), m.agent_id,
                    m.kind, m.text, m.source, m.pinned, m.enabled, m.created_at, m.updated_at
             FROM memories m LEFT JOIN sessions s ON s.id = m.session_id
             WHERE (?1 IS NULL OR m.scope = ?1)
               AND (?2 IS NULL OR m.text LIKE ?2)
             ORDER BY m.pinned DESC, m.updated_at DESC, m.id DESC
             LIMIT 500",
        )?;
        let rows = statement.query_map(params![scope, needle], read_memory)?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }

    pub fn memory(&self, id: &str) -> Result<Memory> {
        let mut statement = self.connection.prepare(
            "SELECT m.id, m.scope, m.session_id, COALESCE(s.title, ''), m.agent_id,
                    m.kind, m.text, m.source, m.pinned, m.enabled, m.created_at, m.updated_at
             FROM memories m LEFT JOIN sessions s ON s.id = m.session_id
             WHERE m.id = ?1",
        )?;
        statement
            .query_row(params![id], read_memory)
            .optional()?
            .ok_or_else(|| Error::NotFound(format!("memory {id:?}")))
    }

    /// Record the assistant's conclusion for one conversation. The switch and
    /// text normalization are enforced here so callers cannot bypass either;
    /// a row the user edited (`source='manual'`) is never replaced.
    pub fn record_session_conclusion(
        &mut self,
        session_id: &str,
        agent_id: &str,
        text: &str,
        at: &str,
    ) -> Result<Option<Memory>> {
        let session_id = session_id.trim();
        let agent_id = agent_id.trim();
        if session_id.is_empty() {
            return Ok(None);
        }
        let body = conclusion_text(text);
        if body.is_empty() {
            return Ok(None);
        }
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if !record_sessions(&transaction) {
            return Ok(None);
        }
        let changed = upsert_session_conclusion(&transaction, session_id, agent_id, &body, at)?;
        transaction.commit()?;
        if !changed {
            return Ok(None);
        }
        self.memory(&format!("session-memory:{session_id}")).map(Some)
    }

    /// Save a new memory. The text is flattened and capped here rather than in
    /// the page, so the CLI and the UI cannot produce two different shapes.
    pub fn add_memory(&mut self, draft: &MemoryDraft, at: &str) -> Result<Memory> {
        let text = crate::memory::normalize_text(&draft.text);
        if text.is_empty() {
            return Err(Error::Rejected("a memory needs some text".to_string()));
        }
        let scope = crate::memory::normalize_scope(&draft.scope);
        if scope == "session" && draft.session_id.trim().is_empty() {
            return Err(Error::Rejected(
                "a session memory needs the session it belongs to".to_string(),
            ));
        }
        let id = self.next_memory_id()?;
        let source = match draft.source.trim() {
            "agent" => "agent",
            "session" => "session",
            _ => "manual",
        };
        self.connection.execute(
            "INSERT INTO memories (id, scope, session_id, agent_id, kind, text, source, pinned, enabled, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 1, ?9, ?9)",
            params![
                id,
                scope,
                draft.session_id.trim(),
                draft.agent_id.trim(),
                crate::memory::normalize_kind(&draft.kind),
                text,
                source,
                i64::from(draft.pinned),
                at
            ],
        )?;
        self.memory(&id)
    }

    /// Edit one row. A user edit flips `source` to `manual`, which is what stops
    /// the host from overwriting it with the next conversation's conclusion.
    pub fn update_memory(&mut self, id: &str, patch: &MemoryPatch, at: &str) -> Result<Memory> {
        let current = self.memory(id)?;
        let text = match &patch.text {
            Some(value) => {
                let text = crate::memory::normalize_text(value);
                if text.is_empty() {
                    return Err(Error::Rejected("a memory needs some text".to_string()));
                }
                text
            }
            None => current.text.clone(),
        };
        let kind = patch
            .kind
            .as_deref()
            .map_or_else(|| current.kind.clone(), crate::memory::normalize_kind);
        let pinned = patch.pinned.unwrap_or(current.pinned);
        let enabled = patch.enabled.unwrap_or(current.enabled);
        let source = if patch.text.is_some() && current.source != "manual" {
            "manual"
        } else {
            current.source.as_str()
        };
        self.connection.execute(
            "UPDATE memories SET text = ?2, kind = ?3, pinned = ?4, enabled = ?5, source = ?6, updated_at = ?7
             WHERE id = ?1",
            params![id, text, kind, i64::from(pinned), i64::from(enabled), source, at],
        )?;
        self.memory(id)
    }

    pub fn delete_memory(&mut self, id: &str) -> Result<()> {
        let removed = self
            .connection
            .execute("DELETE FROM memories WHERE id = ?1", params![id])?;
        if removed == 0 {
            return Err(Error::NotFound(format!("memory {id:?}")));
        }
        Ok(())
    }

    /// Remove every row in a scope (or all of them). Real deletes: a "clear all"
    /// that left rows behind would be the lie this feature exists to avoid.
    pub fn clear_memories(&mut self, scope: Option<&str>) -> Result<usize> {
        let removed = match scope {
            Some(scope) => self
                .connection
                .execute("DELETE FROM memories WHERE scope = ?1", params![scope])?,
            None => self.connection.execute("DELETE FROM memories", [])?,
        };
        Ok(removed)
    }

    pub fn memory_settings(&self) -> Result<MemorySettings> {
        let mut statement = self
            .connection
            .prepare("SELECT key, value FROM memory_settings")?;
        let rows = statement.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        let mut settings = MemorySettings::default();
        for row in rows {
            let (key, value) = row?;
            match key.as_str() {
                "inject" => settings.inject = value != "0",
                "recordSessions" => settings.record_sessions = value != "0",
                _ => {}
            }
        }
        Ok(settings)
    }

    /// Change one or both switches. `None` keeps the stored value.
    pub fn set_memory_settings(
        &mut self,
        inject: Option<bool>,
        record_sessions: Option<bool>,
    ) -> Result<MemorySettings> {
        for (key, value) in [("inject", inject), ("recordSessions", record_sessions)] {
            let Some(value) = value else { continue };
            self.connection.execute(
                "INSERT INTO memory_settings (key, value) VALUES (?1, ?2)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                params![key, if value { "1" } else { "0" }],
            )?;
        }
        self.memory_settings()
    }

    /// `mem-<millis>-<seq>`, checked against the table: a counter resets with
    /// the process, and a second-resolution id silently replaced a row once.
    fn next_memory_id(&self) -> Result<String> {
        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        loop {
            let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let candidate = format!("mem-{}-{seq}", crate::clock::unix_millis());
            let taken: Option<i64> = self
                .connection
                .query_row(
                    "SELECT 1 FROM memories WHERE id = ?1",
                    params![candidate],
                    |row| row.get(0),
                )
                .optional()?;
            if taken.is_none() {
                return Ok(candidate);
            }
        }
    }

    /// The run records of one agent, newest first.
    ///
    /// A session used to be the only source, which lost every delegated child:
    /// pi runs sub agents inside their parent's process, so they exist only as
    /// `sub_agent` events. The two sources are merged here — main rows from
    /// sessions owned by this agent, sub rows from delegation events naming it.
    ///
    /// `aliases` carries the agent's slug (sessions store the slug, while the
    /// agents page selects by id) and, for the built-in default, the empty
    /// agent id of a conversation opened from the model picker.
    pub fn agent_runs(
        &self,
        agent_id: &str,
        aliases: &[String],
        limit: usize,
    ) -> Result<Vec<AgentRun>> {
        let mut names: Vec<String> = Vec::new();
        for candidate in std::iter::once(agent_id).chain(aliases.iter().map(String::as_str)) {
            if !candidate.trim().is_empty() && !names.iter().any(|name| name == candidate) {
                names.push(candidate.to_string());
            }
        }
        let mut session_ids: Vec<String> = aliases.to_vec();
        if !session_ids.iter().any(|id| id == agent_id) {
            session_ids.push(agent_id.to_string());
        }
        session_ids.dedup();

        let mut rows: Vec<AgentRun> = Vec::new();
        if !session_ids.is_empty() {
            let marks = vec!["?"; session_ids.len()].join(", ");
            let sql = format!(
                "SELECT s.id, s.title, s.updated_at, s.status,
                        (SELECT COUNT(*) FROM runs r WHERE r.session_id = s.id),
                        (SELECT COUNT(*) FROM events e
                           WHERE e.session_id = s.id AND e.kind = 'tool_call')
                        +
                        (SELECT COUNT(DISTINCT json_extract(e.payload, '$.agentId'))
                           FROM events e
                           WHERE e.session_id = s.id AND e.kind = 'sub_agent'
                             AND json_extract(e.payload, '$.phase') = 'started'),
                        COALESCE((
                           SELECT SUM(CAST(json_extract(e.payload, '$.usage.totalTokens') AS INTEGER))
                           FROM events e
                           WHERE e.session_id = s.id AND e.kind = 'usage'
                        ), 0)
                 FROM sessions s
                 WHERE s.agent_id IN ({marks})
                 ORDER BY s.updated_at DESC, s.id DESC LIMIT ?"
            );
            let mut args: Vec<&dyn rusqlite::types::ToSql> =
                session_ids.iter().map(|id| id as &dyn rusqlite::types::ToSql).collect();
            let cap = limit as i64;
            args.push(&cap);
            let mut statement = self.connection.prepare(&sql)?;
            let found = statement.query_map(rusqlite::params_from_iter(args), |row| {
                Ok(AgentRun {
                    session_id: row.get(0)?,
                    title: row.get(1)?,
                    at: row.get(2)?,
                    status: row.get(3)?,
                    turns: row.get(4)?,
                    tool_calls: row.get(5)?,
                    tokens: row.get(6)?,
                    kind: "main".to_string(),
                    agent_name: agent_id.to_string(),
                    run_key: String::new(),
                })
            })?;
            for row in found {
                let mut run = row?;
                run.run_key = run.session_id.clone();
                rows.push(run);
            }
        }

        // Delegations: fold the event stream into one row per child call.
        //
        // Filter in Rust, not SQL: a progress snapshot can omit `name` even
        // though it belongs to a child announced with one. Selecting only rows
        // that carry the name used to drop every tool call from the count.
        if !names.is_empty() {
            let mut statement = self.connection.prepare(
                "SELECT e.session_id, COALESCE(s.title, ''), e.payload, e.at
                 FROM events e LEFT JOIN sessions s ON s.id = e.session_id
                 WHERE e.kind = 'sub_agent'
                 ORDER BY e.session_id, e.at, e.seq LIMIT 5000",
            )?;
            let found = statement.query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                ))
            })?;
            let mut raw: Vec<(String, String, serde_json::Value, String)> = Vec::new();
            for row in found {
                let (session_id, title, payload, at) = row?;
                let event: serde_json::Value = serde_json::from_str(&payload).unwrap_or_default();
                raw.push((session_id, title, event, at));
            }
            let key_of = |session: &str, event: &serde_json::Value| -> String {
                format!(
                    "{}|{}",
                    session,
                    event.get("agentId").and_then(serde_json::Value::as_str).unwrap_or("")
                )
            };
            let matching: std::collections::BTreeSet<String> = raw
                .iter()
                .filter(|(_, _, event, _)| {
                    event
                        .get("name")
                        .and_then(serde_json::Value::as_str)
                        .is_some_and(|name| names.iter().any(|wanted| wanted == name))
                })
                .map(|(session, _, event, _)| key_of(session, event))
                .collect();
            let mut children: std::collections::BTreeMap<String, AgentRun> =
                std::collections::BTreeMap::new();
            for (session_id, session_title, event, at) in raw {
                let key = key_of(&session_id, &event);
                if !matching.contains(&key) {
                    continue;
                }
                let phase = event.get("phase").and_then(serde_json::Value::as_str).unwrap_or("");
                let child = children.entry(key.clone()).or_insert_with(|| AgentRun {
                    session_id: session_id.clone(),
                    title: session_title.clone(),
                    at: at.clone(),
                    turns: 1,
                    tool_calls: 0,
                    tokens: 0,
                    status: "running".to_string(),
                    kind: "sub".to_string(),
                    agent_name: event
                        .get("name")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or_default()
                        .to_string(),
                    run_key: key,
                });
                if phase == "started" {
                    if let Some(task) = event.get("task").and_then(serde_json::Value::as_str) {
                        let short: String = task.chars().take(80).collect();
                        child.title = if task.chars().count() > 80 {
                            format!("{short}…")
                        } else {
                            short
                        };
                    }
                    child.at = at.clone();
                }
                if phase == "snapshot" {
                    let calls = event
                        .get("steps")
                        .and_then(serde_json::Value::as_array)
                        .map(|steps| {
                            steps
                                .iter()
                                .filter(|step| {
                                    step.get("kind").and_then(serde_json::Value::as_str)
                                        == Some("tool")
                                })
                                .count() as i64
                        })
                        .unwrap_or(0);
                    child.tool_calls = child.tool_calls.max(calls);
                }
                if matches!(phase, "completed" | "failed" | "interrupted") {
                    child.status = phase.to_string();
                    if let Some(usage) = event.get("usage") {
                        let number = |key: &str| -> i64 {
                            usage
                                .get(key)
                                .and_then(serde_json::Value::as_i64)
                                .unwrap_or(0)
                        };
                        if let Some(turns) = usage.get("turns").and_then(serde_json::Value::as_i64) {
                            child.turns = turns.max(1);
                        }
                        let total = number("totalTokens");
                        child.tokens = if total > 0 {
                            total
                        } else {
                            number("input") + number("output") + number("cacheRead")
                        };
                    }
                }
            }
            rows.extend(children.into_values());
        }

        rows.sort_by(|left, right| right.at.cmp(&left.at).then_with(|| right.run_key.cmp(&left.run_key)));
        rows.truncate(limit);
        Ok(rows)
    }

    /// History page. `cursor` is the opaque `updated_at|id` of the last row of
    /// the previous page; ordering is `pinned DESC, updated_at DESC, id DESC`,
    /// which is total, so pages never overlap or skip.
    pub fn sessions(&self, query: &SessionQuery) -> Result<SessionPage> {
        let query = query.normalized();
        let use_fts = query
            .search
            .as_deref()
            .and_then(fts_search_phrase)
            .is_some();
        match self.session_page(&query, use_fts) {
            Ok(page) => Ok(page),
            // A search that the trigram query cannot answer falls back to the
            // original LIKE scan so results stay correct.
            Err(_error) if use_fts => self.session_page(&query, false),
            Err(error) => Err(error),
        }
    }

    fn session_page(&self, query: &SessionQuery, use_fts: bool) -> Result<SessionPage> {
        let limit = query.page_size();
        let (where_clause, args) = session_filters(query, use_fts);

        let sql = format!(
            "{SESSION_SELECT}{where_clause} ORDER BY s.pinned DESC, s.updated_at DESC, s.id DESC LIMIT {}",
            limit + 1
        );
        let mut statement = self.connection.prepare(&sql)?;
        let rows = statement.query_map(rusqlite::params_from_iter(args), map_session)?;
        let mut sessions = rows.collect::<std::result::Result<Vec<_>, _>>()?;

        let next_cursor = if sessions.len() > limit {
            sessions.truncate(limit);
            sessions
                .last()
                .map(|row| format!("{}|{}", row.updated_at, row.id))
        } else {
            None
        };

        let total = self.count_sessions(query, use_fts)?;
        Ok(SessionPage {
            sessions,
            next_cursor,
            total,
        })
    }

    fn count_sessions(&self, query: &SessionQuery, use_fts: bool) -> Result<i64> {
        let (where_clause, args) = session_filters(query, use_fts);
        let sql = format!("SELECT COUNT(*) FROM sessions s{where_clause}");
        let total: i64 =
            self.connection
                .query_row(&sql, rusqlite::params_from_iter(args), |row| row.get(0))?;
        Ok(total)
    }

    /// Projects that still have at least one live session, most recent first.
    ///
    /// The count is computed from `sessions`, not stored on the project row: a
    /// denormalised counter is exactly the thing that drifts after a delete.
    pub fn projects(&self) -> Result<Vec<ProjectSummary>> {
        let mut statement = self.connection.prepare(
            "SELECT p.path, p.name, COUNT(s.id) AS session_count,
                    COALESCE(MAX(s.updated_at), p.last_used_at) AS last_updated
             FROM projects p
             LEFT JOIN sessions s ON s.project_path = p.path AND s.archived = 0
             GROUP BY p.path
             HAVING session_count > 0
             ORDER BY last_updated DESC, p.path",
        )?;
        let rows = statement.query_map([], |row| {
            Ok(ProjectSummary {
                path: row.get(0)?,
                name: row.get(1)?,
                session_count: row.get(2)?,
                last_updated: row.get(3)?,
            })
        })?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }

    // ---- messages -------------------------------------------------------

    /// Insert a message and bump the session preview. `seq` is allocated here so
    /// the caller cannot invent one.
    pub fn append_message(
        &mut self,
        session_id: &str,
        run_id: Option<&str>,
        role: Role,
        text: &str,
        at: &str,
        meta: Option<&serde_json::Value>,
    ) -> Result<i64> {
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let seq: i64 = transaction.query_row(
            "SELECT COALESCE(MAX(seq), 0) + 1 FROM messages WHERE session_id = ?1",
            params![session_id],
            |row| row.get(0),
        )?;
        let id = format!("{session_id}:m{seq}");
        transaction.execute(
            "INSERT INTO messages (id, session_id, run_id, role, text, seq, created_at, meta)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                id,
                session_id,
                run_id,
                role.as_str(),
                text,
                seq,
                at,
                meta.map(std::string::ToString::to_string)
            ],
        )?;
        if role == Role::Assistant {
            let preview: String = text.chars().take(160).collect();
            transaction.execute(
                "UPDATE sessions SET preview = ?2, updated_at = ?3 WHERE id = ?1",
                params![session_id, preview, at],
            )?;
            // One conclusion row per conversation, from the assistant's own last
            // answer. A row the user edited (`source='manual'`) or pinned is left
            // alone: their version wins over the machine's.
            if record_sessions(&transaction) {
                let body = conclusion_text(text);
                if !body.is_empty() {
                    let agent: String = transaction
                        .query_row(
                            "SELECT agent_id FROM sessions WHERE id = ?1",
                            params![session_id],
                            |row| row.get(0),
                        )
                        .unwrap_or_default();
                    upsert_session_conclusion(&transaction, session_id, &agent, &body, at)?;
                }
            }
        } else {
            transaction.execute(
                "UPDATE sessions SET updated_at = ?2 WHERE id = ?1",
                params![session_id, at],
            )?;
        }
        transaction.commit()?;
        Ok(seq)
    }

    pub fn messages(&self, session_id: &str) -> Result<Vec<Message>> {
        let mut statement = self.connection.prepare(
            "SELECT id, session_id, run_id, role, text, seq, created_at, meta
             FROM messages WHERE session_id = ?1 ORDER BY seq",
        )?;
        let rows = statement.query_map(params![session_id], |row| {
            let role: String = row.get(3)?;
            let meta: Option<String> = row.get(7)?;
            Ok(Message {
                id: row.get(0)?,
                session_id: row.get(1)?,
                run_id: row.get(2)?,
                role: Role::from_label(&role).unwrap_or(Role::System),
                text: row.get(4)?,
                seq: row.get(5)?,
                created_at: row.get(6)?,
                meta: meta.and_then(|text| serde_json::from_str(&text).ok()),
            })
        })?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }

    /// Drop every message of a session, used after a successful compaction.
    pub fn replace_messages(&mut self, session_id: &str, messages: &[Message]) -> Result<()> {
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        transaction.execute(
            "DELETE FROM messages WHERE session_id = ?1",
            params![session_id],
        )?;
        {
            let mut insert = transaction.prepare(
                "INSERT INTO messages (id, session_id, run_id, role, text, seq, created_at, meta)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            )?;
            for message in messages {
                insert.execute(params![
                    message.id,
                    message.session_id,
                    message.run_id,
                    message.role.as_str(),
                    message.text,
                    message.seq,
                    message.created_at,
                    message.meta.as_ref().map(std::string::ToString::to_string)
                ])?;
            }
        }
        transaction.commit()?;
        Ok(())
    }

    // ---- runs -----------------------------------------------------------

    pub fn start_run(&mut self, run: &Run) -> Result<()> {
        self.connection.execute(
            "INSERT INTO runs (id, session_id, status, started_at, ended_at, error, prompt)
             VALUES (?1, ?2, ?3, ?4, NULL, NULL, ?5)",
            params![
                run.id,
                run.session_id,
                run.status.as_str(),
                run.started_at,
                run.prompt
            ],
        )?;
        Ok(())
    }

    pub fn finish_run(
        &mut self,
        id: &str,
        status: RunStatus,
        ended_at: &str,
        error: Option<&str>,
    ) -> Result<()> {
        let changed = self.connection.execute(
            "UPDATE runs SET status = ?2, ended_at = ?3, error = ?4 WHERE id = ?1",
            params![id, status.as_str(), ended_at, error],
        )?;
        expect_one(changed, "run", id)
    }

    pub fn runs(&self, session_id: &str) -> Result<Vec<Run>> {
        let mut statement = self.connection.prepare(
            "SELECT id, session_id, status, started_at, ended_at, error, prompt
             FROM runs WHERE session_id = ?1 ORDER BY started_at",
        )?;
        let rows = statement.query_map(params![session_id], |row| {
            let status: String = row.get(2)?;
            Ok(Run {
                id: row.get(0)?,
                session_id: row.get(1)?,
                status: RunStatus::from_label(&status).unwrap_or(RunStatus::Failed),
                started_at: row.get(3)?,
                ended_at: row.get(4)?,
                error: row.get(5)?,
                prompt: row.get(6)?,
            })
        })?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }

    /// Mark every run still marked running as failed, and reset the sessions
    /// that were waiting on it. Called on start-up: a process that died mid-run
    /// must not leave a session "running" forever, or its next send is refused.
    pub fn fail_interrupted_runs(&mut self, at: &str) -> Result<usize> {
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let changed = transaction.execute(
            "UPDATE runs SET status = 'failed', ended_at = ?1, error = 'process exited during the run'
             WHERE status = 'running'",
            params![at],
        )?;
        transaction.execute(
            "UPDATE sessions SET status = 'idle', updated_at = ?1
             WHERE status = 'running'
               AND NOT EXISTS (
                   SELECT 1 FROM runs r WHERE r.session_id = sessions.id AND r.status = 'running')",
            params![at],
        )?;
        transaction.commit()?;
        Ok(changed)
    }

    /// Close the child agents a finished run left open.
    ///
    /// Sub-agent state is the last observation the runtime sent, so a child
    /// that never reported its end keeps whatever it last said — "running",
    /// long after the process that was running it is gone. The ledger is
    /// append-only, so the fix is one more observation per agent: the card then
    /// replays as interrupted instead of showing work nobody is doing.
    ///
    /// Async runs are left open on purpose: `pi-subagents` runs the child in a
    /// detached process that outlives the parent turn and the parent process,
    /// and its terminal state arrives as a `subagent-notify` observation or the
    /// host binding. Sealing those rows here painted a live async run as
    /// interrupted with a reason the runtime never said.
    ///
    /// `run` limits the sweep to one run (a turn that just ended); `None` sweeps
    /// every session (after a process died mid-run).
    pub fn seal_open_subagents(&mut self, run: Option<&str>, reason: &str) -> Result<usize> {
        let rows: Vec<(String, String, String)> = {
            let mut statement = self.connection.prepare(
                "SELECT session_id, run_id, payload FROM events
                 WHERE kind = ?1 AND (?2 IS NULL OR run_id = ?2)
                 ORDER BY session_id, seq",
            )?;
            let rows = statement.query_map(params![EventKind::SubAgent.as_str(), run], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                ))
            })?;
            rows.collect::<std::result::Result<Vec<_>, _>>()?
        };

        // The last word per agent wins; earlier observations are its history.
        let mut last: std::collections::BTreeMap<(String, String, String), String> =
            std::collections::BTreeMap::new();
        // Async runs and every identity linked to one by its tool call or native
        // run ids. The launch event may predate the `async` receipt and omit
        // `async`, so sharing those ids is what ties the two rows together.
        let mut async_owned: std::collections::BTreeSet<(String, String)> =
            std::collections::BTreeSet::new();
        let mut links: std::collections::BTreeMap<(String, String), Vec<(String, String)>> =
            std::collections::BTreeMap::new();
        for (session, run_id, payload) in rows {
            let Ok(value) = serde_json::from_str::<serde_json::Value>(&payload) else {
                continue;
            };
            let Some(agent) = value
                .get("agentId")
                .and_then(serde_json::Value::as_str)
                .filter(|id| !id.is_empty())
            else {
                continue;
            };
            let status = value
                .get("status")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("")
                .to_string();
            let identity = (session.clone(), agent.to_string());
            let is_async = value
                .get("mode")
                .and_then(serde_json::Value::as_str)
                == Some("async")
                || value.get("asyncReceipt").and_then(serde_json::Value::as_bool) == Some(true)
                || value.get("notification").and_then(serde_json::Value::as_bool) == Some(true);
            if is_async {
                async_owned.insert(identity.clone());
            }
            for field in ["toolCallId", "runId", "asyncId", "asyncDir"] {
                if let Some(link) = value
                    .get(field)
                    .and_then(serde_json::Value::as_str)
                    .filter(|link| !link.is_empty())
                {
                    links
                        .entry((session.clone(), format!("{run_id}:{field}:{link}")))
                        .or_default()
                        .push(identity.clone());
                }
            }
            last.insert((session, run_id, agent.to_string()), status);
        }
        // One async observation makes every identity sharing its ids async too.
        loop {
            let mut changed = false;
            for identities in links.values() {
                if !identities.iter().any(|identity| async_owned.contains(identity)) {
                    continue;
                }
                for identity in identities {
                    if async_owned.insert(identity.clone()) {
                        changed = true;
                    }
                }
            }
            if !changed {
                break;
            }
        }

        let mut sealed = 0;
        for ((session, run_id, agent), status) in last {
            if matches!(status.as_str(), "completed" | "failed" | "interrupted") {
                continue;
            }
            if async_owned.contains(&(session.clone(), agent.clone())) {
                continue;
            }
            let payload = serde_json::json!({
                "agentId": agent,
                "status": "interrupted",
                "phase": "interrupted",
                "error": reason,
            });
            self.append_event(&session, &run_id, EventKind::SubAgent, &payload)?;
            sealed += 1;
        }
        Ok(sealed)
    }

    // ---- events ---------------------------------------------------------

    /// Append one adapter event, allocating the session-wide `seq` here.
    pub fn append_event(
        &mut self,
        session_id: &str,
        run_id: &str,
        kind: EventKind,
        payload: &serde_json::Value,
    ) -> Result<RunEvent> {
        // Immediate: WAL deferred read-to-write upgrades can fail instantly
        // with SQLITE_BUSY_SNAPSHOT when another connection committed between
        // the read and the write, bypassing the busy timeout. Taking the write
        // lock up front makes concurrent connections queue instead.
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let seq: i64 = transaction.query_row(
            "SELECT COALESCE(MAX(seq), 0) + 1 FROM events WHERE session_id = ?1",
            params![session_id],
            |row| row.get(0),
        )?;
        let at = crate::clock::now_rfc3339();
        transaction.execute(
            "INSERT INTO events (session_id, run_id, seq, kind, at, payload)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                session_id,
                run_id,
                seq,
                kind.as_str(),
                at,
                payload.to_string()
            ],
        )?;
        transaction.commit()?;
        Ok(RunEvent {
            session_id: session_id.to_string(),
            run_id: run_id.to_string(),
            seq,
            kind,
            at,
            payload: payload.clone(),
        })
    }

    pub fn events(&self, session_id: &str) -> Result<Vec<RunEvent>> {
        self.events_after(session_id, 0, None)
    }

    /// Events after a cursor, optionally restricted to one run.
    ///
    /// The poll path must not load a long session's whole history on every
    /// 120 ms tick: a session with tens of thousands of rows per turn made each
    /// read deserialize every event before filtering in Rust. The cursor is in
    /// SQL so SQLite walks the `(session_id, seq)` primary key from the point
    /// the page actually needs.
    pub fn events_after(
        &self,
        session_id: &str,
        after_seq: i64,
        run_id: Option<&str>,
    ) -> Result<Vec<RunEvent>> {
        let sql = if run_id.is_some() {
            "SELECT session_id, run_id, seq, kind, at, payload
             FROM events WHERE session_id = ?1 AND seq > ?2 AND run_id = ?3 ORDER BY seq"
        } else {
            "SELECT session_id, run_id, seq, kind, at, payload
             FROM events WHERE session_id = ?1 AND seq > ?2 ORDER BY seq"
        };
        let mut statement = self.connection.prepare(sql)?;
        let map = |row: &rusqlite::Row<'_>| -> rusqlite::Result<RunEvent> {
            let kind: String = row.get(3)?;
            let payload: String = row.get(5)?;
            Ok(RunEvent {
                session_id: row.get(0)?,
                run_id: row.get(1)?,
                seq: row.get(2)?,
                kind: EventKind::from_label(&kind).unwrap_or(EventKind::Unknown),
                at: row.get(4)?,
                payload: serde_json::from_str(&payload).unwrap_or(serde_json::Value::Null),
            })
        };
        let rows = match run_id {
            Some(run) => statement.query_map(params![session_id, after_seq, run], map)?,
            None => statement.query_map(params![session_id, after_seq], map)?,
        };
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }

    /// The highest event sequence in one session; zero before the first event.
    pub fn latest_seq(&self, session_id: &str) -> Result<i64> {
        Ok(self.connection.query_row(
            "SELECT COALESCE(MAX(seq), 0) FROM events WHERE session_id = ?1",
            params![session_id],
            |row| row.get(0),
        )?)
    }

    #[must_use]
    pub fn raw(&self) -> &Connection {
        &self.connection
    }
}

const SESSION_SELECT: &str = "SELECT s.id, s.runtime_id, s.title, s.status, s.native_id, s.model,
        s.project_path, s.parent_id, s.branch_at, s.allow_tools, s.tools, s.pinned, s.archived,
        s.created_at, s.updated_at, s.preview, s.agent_id, s.thinking, s.message_count
     FROM sessions s";

fn map_session(row: &rusqlite::Row<'_>) -> rusqlite::Result<SessionSummary> {
    let status: String = row.get(3)?;
    Ok(SessionSummary {
        id: row.get(0)?,
        runtime_id: row.get(1)?,
        title: row.get(2)?,
        status: SessionStatus::from_label(&status).unwrap_or(SessionStatus::Failed),
        native_id: row.get(4)?,
        model: row.get(5)?,
        project_path: row.get(6)?,
        parent_id: row.get(7)?,
        branch_at: row.get(8)?,
        allow_tools: row.get::<_, i64>(9)? == 1,
        tools: row
            .get::<_, String>(10)?
            .split(',')
            .filter(|name| !name.is_empty())
            .map(str::to_string)
            .collect(),
        pinned: row.get::<_, i64>(11)? == 1,
        archived: row.get::<_, i64>(12)? == 1,
        created_at: row.get(13)?,
        updated_at: row.get(14)?,
        preview: row.get(15)?,
        agent_id: row.get(16)?,
        thinking: row.get(17)?,
        message_count: row.get(18)?,
    })
}

/// `WHERE` clause and its positional arguments for one query.
///
/// The cursor is a row identity, not an offset: paging by offset over a list
/// that the running turn keeps updating would skip or repeat rows.
fn session_filters(query: &SessionQuery, use_fts: bool) -> (String, Vec<rusqlite::types::Value>) {
    let mut clauses: Vec<String> = Vec::new();
    let mut args: Vec<rusqlite::types::Value> = Vec::new();

    if let Some(runtime_id) = query.runtime_id.as_deref() {
        clauses.push(format!("s.runtime_id = ?{}", args.len() + 1));
        args.push(runtime_id.to_string().into());
    }
    if let Some(project_path) = query.project_path.as_deref() {
        clauses.push(format!("s.project_path = ?{}", args.len() + 1));
        args.push(project_path.to_string().into());
    }
    if !query.include_archived {
        clauses.push("s.archived = 0".to_string());
    }
    if let Some(search) = query.search.as_deref() {
        let like_index = args.len() + 1;
        let like = format!("%{search}%");
        let phrase = if use_fts {
            fts_search_phrase(search)
        } else {
            None
        };
        if let Some(phrase) = phrase {
            let phrase_index = like_index + 1;
            clauses.push(format!(
                "(s.title LIKE ?{like_index} OR s.preview LIKE ?{like_index} OR s.id IN (
                    SELECT m.session_id FROM messages_fts
                    JOIN messages m ON m.rowid = messages_fts.rowid
                    WHERE messages_fts MATCH ?{phrase_index}))"
            ));
            args.push(like.into());
            args.push(phrase.into());
        } else {
            clauses.push(format!(
                "(s.title LIKE ?{like_index} OR s.preview LIKE ?{like_index} OR EXISTS (
                    SELECT 1 FROM messages m
                    WHERE m.session_id = s.id AND m.text LIKE ?{like_index}))"
            ));
            args.push(like.into());
        }
    }
    if let Some(cursor) = query.cursor.as_deref().and_then(split_cursor) {
        let position = args.len() + 1;
        clauses.push(format!(
            "(s.pinned, s.updated_at, s.id) <
             (SELECT pinned, updated_at, id FROM sessions WHERE id = ?{position})"
        ));
        args.push(cursor.into());
    }

    let where_clause = if clauses.is_empty() {
        String::new()
    } else {
        format!(" WHERE {}", clauses.join(" AND "))
    };
    (where_clause, args)
}

/// Display name for a project directory: its last segment.
fn project_name(path: &str) -> String {
    let trimmed = path.trim().trim_end_matches(['\\', '/']);
    trimmed
        .rsplit(['\\', '/'])
        .next()
        .filter(|name| !name.is_empty())
        .unwrap_or(trimmed)
        .to_string()
}

/// Whether a column exists on an existing table.
fn column_exists(connection: &Connection, table: &str, column: &str) -> Result<bool> {
    let mut statement = connection.prepare(&format!("PRAGMA table_info({table})"))?;
    let existing = statement
        .query_map([], |row| row.get::<_, String>(1))?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(existing.iter().any(|name| name == column))
}

/// Whether a table or virtual table already exists.
fn table_exists(connection: &Connection, name: &str) -> Result<bool> {
    let exists: i64 = connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1)",
        params![name],
        |row| row.get(0),
    )?;
    Ok(exists != 0)
}

/// Add a column to an existing table when it is missing.
fn ensure_column(
    connection: &Connection,
    table: &str,
    column: &str,
    declaration: &str,
) -> Result<()> {
    if column_exists(connection, table, column)? {
        return Ok(());
    }
    connection.execute_batch(&format!(
        "ALTER TABLE {table} ADD COLUMN {column} {declaration}"
    ))?;
    Ok(())
}

/// A safely quoted FTS5 phrase for a query the trigram index can answer.
///
/// Trigram tokens are three Unicode characters, so shorter terms fall back to
/// `LIKE`. Quotes are doubled so the term is always a literal phrase, never FTS
/// query syntax; the caller also falls back to `LIKE` if SQLite rejects it.
fn fts_search_phrase(search: &str) -> Option<String> {
    if search.chars().count() < 3 || search.contains('\0') {
        return None;
    }
    Some(format!("\"{}\"", search.replace('"', "\"\"")))
}

fn split_cursor(cursor: &str) -> Option<String> {
    let (_, id) = cursor.rsplit_once('|')?;
    if id.is_empty() {
        None
    } else {
        Some(id.to_string())
    }
}

fn expect_one(changed: usize, what: &str, id: &str) -> Result<()> {
    if changed == 0 {
        Err(Error::NotFound(format!("{what} {id:?}")))
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod persona_tests {
    use super::*;

    fn session(store: &mut Store, id: &str, agent_id: &str) {
        store
            .create_session(&NewSession {
                id,
                runtime_id: "pi",
                title: "迁移评估",
                model: "auto/fast",
                project_path: "D:/work/api",
                parent_id: "",
                branch_at: 0,
                allow_tools: true,
                tools: &["read".to_string(), "grep".to_string()],
                agent_id,
                thinking: "high",
                system_prompt: "你是迁移工程师，仓库 {{repo_path}}",
                append_prompt: "历史结论摘要",
                skills: &["D:/skills/review.md".to_string()],
                at: "2026-11-15T00:00:00Z",
            })
            .expect("create");
    }

    #[test]
    fn chats_titled_after_a_persona_are_found_with_their_opening_prompt() {
        let mut store = Store::open_in_memory().expect("store");
        session(&mut store, "s1", "migration-engineer");
        session(&mut store, "s2", "migration-engineer");
        store
            .rename_session("s1", "迁移工程师", "2026-11-16T00:00:00Z")
            .expect("rename to the persona");
        store
            .rename_session("s2", "迁移工程师", "2026-11-16T00:00:00Z")
            .expect("rename to the persona");
        store
            .append_message(
                "s1",
                None,
                Role::User,
                "帮我评估这次迁移\n第二行",
                "2026-11-16T00:00:01Z",
                None,
            )
            .expect("first prompt");

        let rows = store.sessions_titled("迁移工程师").expect("lookup");
        assert_eq!(rows.len(), 2);
        let named = rows.iter().find(|(id, _, _)| id == "s1").expect("s1");
        assert_eq!(named.1, "migration-engineer");
        assert_eq!(named.2, "帮我评估这次迁移\n第二行");
        // Nothing was said in s2: the host leaves its title alone.
        let blank = rows.iter().find(|(id, _, _)| id == "s2").expect("s2");
        assert_eq!(blank.2, "");
        // A title that is not the persona's name is never reported.
        assert!(store.sessions_titled("迁移评估").expect("lookup").is_empty());
    }

    #[test]
    fn the_persona_is_stored_and_read_back_for_every_later_turn() {
        let mut store = Store::open_in_memory().expect("store");
        session(&mut store, "s1", "migration-engineer");
        let persona = store.persona("s1").expect("persona");
        assert_eq!(persona.agent_id, "migration-engineer");
        assert_eq!(persona.thinking, "high");
        assert_eq!(persona.system_prompt, "你是迁移工程师，仓库 {{repo_path}}");
        assert_eq!(persona.append_prompt, "历史结论摘要");
        assert_eq!(persona.skills, vec!["D:/skills/review.md"]);
        let row = store.session("s1").expect("row");
        assert_eq!(row.agent_id, "migration-engineer");
        assert_eq!(row.thinking, "high");
    }

    #[test]
    fn an_old_session_without_a_persona_opens_with_empty_defaults() {
        let mut store = Store::open_in_memory().expect("store");
        session(&mut store, "s1", "");
        // The migration adds empty columns to rows written by the older build.
        store
            .raw()
            .execute(
                "UPDATE sessions SET thinking = '', system_prompt = '', append_prompt = '', skills = '' WHERE id = 's1'",
                [],
            )
            .expect("simulate an old row");
        let persona = store.persona("s1").expect("persona");
        assert_eq!(persona, SessionPersona::default());
    }

    #[test]
    fn run_records_are_counted_not_invented_and_are_scoped_to_one_agent() {
        let mut store = Store::open_in_memory().expect("store");
        session(&mut store, "a1", "agent-a");
        session(&mut store, "a2", "agent-a");
        session(&mut store, "b1", "agent-b");
        store
            .append_event(
                "a1",
                "r1",
                EventKind::ToolCall,
                &serde_json::json!({ "name": "read" }),
            )
            .expect("tool event");
        store
            .append_event(
                "a1",
                "r1",
                EventKind::Usage,
                &serde_json::json!({ "usage": { "totalTokens": 42 } }),
            )
            .expect("usage event");
        let runs = store.agent_runs("agent-a", &[], 20).expect("runs");
        assert_eq!(runs.len(), 2);
        let first = runs.iter().find(|run| run.session_id == "a1").expect("a1");
        assert_eq!(first.tool_calls, 1);
        assert_eq!(first.tokens, 42);
        assert_eq!(first.turns, 0, "no run row means no turns");
        assert!(
            store
                .agent_runs("agent-b", &[], 20)
                .expect("b")
                .iter()
                .all(|r| r.session_id == "b1")
        );
        assert!(store.agent_memory(&["agent-a"], 3).expect("memory").is_empty());
    }

    /// The ledger stores the slug, the page selects by id. One without the
    /// other used to make every saved agent's run list empty.
    #[test]
    fn a_saved_agent_finds_its_sessions_by_slug() {
        let mut store = Store::open_in_memory().expect("store");
        session(&mut store, "s1", "night-reviewer");
        let none = store.agent_runs("agent-123", &[], 20).expect("runs");
        assert!(none.is_empty(), "id alone cannot match a stored slug");
        let found = store
            .agent_runs("agent-123", &["night-reviewer".to_string()], 20)
            .expect("runs");
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].session_id, "s1");
        assert_eq!(found[0].kind, "main");
        assert_eq!(found[0].run_key, "s1");
    }

    /// Recall has the same id-versus-slug problem as the run list, plus the empty
    /// id a chat started from the model picker stores. Asking for the catalog id
    /// alone returned nothing, which made the switch look dead.
    #[test]
    fn agent_memory_reads_every_name_the_ledger_files_a_session_under() {
        let mut store = Store::open_in_memory().expect("store");
        session(&mut store, "s1", "night-reviewer");
        session(&mut store, "s2", "");
        store
            .append_message(
                "s1",
                None,
                Role::Assistant,
                "这次迁移先做兼容层",
                "2026-11-15T00:00:01Z",
                None,
            )
            .expect("first conclusion");
        store
            .append_message("s2", None, Role::Assistant, "你好", "2026-11-15T00:00:02Z", None)
            .expect("picker chat");

        // The catalog id alone finds nothing: the ledger stored the slug.
        assert!(store
            .agent_memory(&["agent-123"], 3)
            .expect("memory")
            .is_empty());

        let by_slug = store
            .agent_memory(&["agent-123", "night-reviewer"], 3)
            .expect("memory");
        assert_eq!(by_slug.len(), 1);
        assert_eq!(by_slug[0].1, "这次迁移先做兼容层");

        // The built-in agent also owns the chats nothing was bound to.
        let picker = store.agent_memory(&["default", ""], 3).expect("memory");
        assert_eq!(picker.len(), 1);
        assert_eq!(picker[0].1, "你好");
    }

    /// A delegated child has no session of its own. Its whole record is in the
    /// event stream, and the snapshots repeat steps, so `max` not `sum`.
    #[test]
    fn delegated_children_get_their_own_run_rows() {
        let mut store = Store::open_in_memory().expect("store");
        session(&mut store, "s1", "parent");
        let mut event = |payload: serde_json::Value| {
            store
                .append_event("s1", "r1", EventKind::SubAgent, &payload)
                .expect("event");
        };
        event(serde_json::json!({
            "agentId": "call_1#0", "name": "scout", "phase": "started",
            "task": "清点仓库里的测试文件，并报告数量", "status": "running"
        }));
        event(serde_json::json!({
            "agentId": "call_1#0", "phase": "snapshot", "status": "running",
            "steps": [
                { "kind": "tool", "name": "ls" },
                { "kind": "tool", "name": "find" },
                { "kind": "text", "name": "" }
            ]
        }));
        event(serde_json::json!({
            "agentId": "call_1#0", "phase": "snapshot", "status": "running",
            "steps": [
                { "kind": "tool", "name": "ls" },
                { "kind": "tool", "name": "find" },
                { "kind": "tool", "name": "cat" },
                { "kind": "text", "name": "" }
            ]
        }));
        event(serde_json::json!({
            "agentId": "call_1#0", "name": "scout", "phase": "completed",
            "status": "completed", "result": "12 files",
            "usage": { "turns": 2, "input": 30, "output": 7, "cacheRead": 12 }
        }));
        // A different child in the same conversation must not be folded in.
        event(serde_json::json!({
            "agentId": "call_1#1", "name": "reviewer", "phase": "started",
            "task": "审阅改动", "status": "running"
        }));

        // The parent only owns the conversation; the children are separate
        // rows on the agents named in the delegation events.
        let parent = store
            .agent_runs("parent", &["parent".to_string()], 20)
            .expect("parent runs");
        assert_eq!(parent.len(), 1);
        assert_eq!(parent[0].kind, "main");
        assert_eq!(
            parent[0].tool_calls, 2,
            "two delegations are two tool calls, but the child's tools are its own"
        );

        let rows = store
            .agent_runs("scout", &["scout".to_string()], 20)
            .expect("scout runs");
        assert_eq!(rows.len(), 1, "one child call, however many observations");
        let scout = &rows[0];
        assert_eq!(scout.tool_calls, 3, "cumulative snapshots must not be summed");
        assert_eq!(scout.turns, 2);
        assert_eq!(scout.tokens, 49, "input + output + cache read");
        assert_eq!(scout.status, "completed");
        assert!(scout.title.contains("清点仓库"));
        let reviewer = store
            .agent_runs("reviewer", &["reviewer".to_string()], 20)
            .expect("reviewer runs");
        assert_eq!(reviewer.len(), 1);
        assert_eq!(reviewer[0].tool_calls, 0);
        assert_eq!(reviewer[0].status, "running");
    }
}

#[cfg(test)]
mod project_tests {
    use super::*;

    fn session(store: &mut Store, id: &str, project: &str) {
        store
            .create_session(&NewSession {
                id,
                runtime_id: "pi",
                title: "迁移评估",
                model: "auto/fast",
                project_path: project,
                parent_id: "",
                branch_at: 0,
                allow_tools: true,
                tools: &[],
                agent_id: "",
                thinking: "",
                system_prompt: "",
                append_prompt: "",
                skills: &[],
                at: "2026-12-08T00:00:00Z",
            })
            .expect("create");
    }

    #[test]
    fn detaching_drops_the_grouping_and_keeps_the_other_conversation() {
        let mut store = Store::open_in_memory().expect("store");
        session(&mut store, "s1", "D:/work/alpha");
        session(&mut store, "s2", "D:/work/alpha");

        store
            .set_project("s1", "", "2026-12-08T00:00:01Z")
            .expect("detach");

        // The conversation survives, and it is a personal chat now.
        let detached = store.session("s1").expect("s1");
        assert_eq!(detached.project_path, "");
        // Nothing was deleted: the folder still holds the other conversation.
        let projects = store.projects().expect("projects");
        assert_eq!(projects.len(), 1);
        assert_eq!(projects[0].session_count, 1);

        store
            .set_project("s2", "", "2026-12-08T00:00:02Z")
            .expect("detach the last one");
        // The last conversation leaving retires the project row, exactly like
        // deleting it would have.
        assert!(store.projects().expect("projects").is_empty());
        assert!(store.session("s2").is_ok());
    }

    #[test]
    fn unbinding_a_project_detaches_all_its_conversations() {
        let mut store = Store::open_in_memory().expect("store");
        session(&mut store, "s1", "D:/work/alpha");
        session(&mut store, "s2", "D:/work/alpha");
        session(&mut store, "s3", "D:/work/beta");

        assert_eq!(
            store
                .unbind_project("D:/work/alpha", "2026-12-08T00:00:05Z")
                .expect("unbind"),
            2
        );
        assert_eq!(store.session("s1").expect("s1").project_path, "");
        assert_eq!(store.session("s2").expect("s2").project_path, "");
        assert_eq!(store.session("s3").expect("s3").project_path, "D:/work/beta");
        let projects = store.projects().expect("projects");
        assert_eq!(projects.len(), 1);
        assert_eq!(projects[0].path, "D:/work/beta");
        assert_eq!(projects[0].session_count, 1);
        assert!(store.session("s1").is_ok());
        assert!(store.session("s2").is_ok());
    }

    #[test]
    fn moving_a_conversation_reindexes_both_projects() {
        let mut store = Store::open_in_memory().expect("store");
        session(&mut store, "s1", "D:/work/alpha");
        session(&mut store, "s2", "D:/work/beta");

        store
            .set_project("s1", "D:/work/beta", "2026-12-08T00:00:03Z")
            .expect("move");

        assert_eq!(store.session("s1").expect("s1").project_path, "D:/work/beta");
        let projects = store.projects().expect("projects");
        // Alpha lost its only conversation and is gone; beta holds both.
        assert_eq!(projects.len(), 1);
        assert_eq!(projects[0].session_count, 2);
    }

    #[test]
    fn an_unknown_session_cannot_be_refiled() {
        let mut store = Store::open_in_memory().expect("store");
        let refused = store.set_project("nope", "", "2026-12-08T00:00:04Z");
        assert!(matches!(refused, Err(Error::NotFound(_))));
    }
}

#[cfg(test)]
mod index_tests {
    use super::*;

    fn audit_indexes(store: &Store) -> Vec<String> {
        let mut statement = store
            .raw()
            .prepare(
                "SELECT name FROM sqlite_master
                 WHERE type = 'index'
                   AND name IN ('events_kind_at', 'events_run_kind', 'events_session_kind', 'runs_started')
                 ORDER BY name",
            )
            .expect("prepare index query");
        let rows = statement
            .query_map([], |row| row.get::<_, String>(0))
            .expect("index rows");
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .expect("collect indexes")
    }

    #[test]
    fn opening_a_ledger_creates_observability_indexes_even_for_an_old_database() {
        let root = std::env::temp_dir().join(format!(
            "anvil-store-indexes-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("scratch dir");
        let db = root.join("ledger.sqlite");
        {
            let store = Store::open(&db).expect("store");
            assert_eq!(
                audit_indexes(&store),
                vec![
                    "events_kind_at",
                    "events_run_kind",
                    "events_session_kind",
                    "runs_started"
                ]
            );
            // Simulate a ledger written by the previous build: it had none of
            // the observability indexes.
            store
                .raw()
                .execute_batch(
                    "DROP INDEX events_kind_at;
                     DROP INDEX events_run_kind;
                     DROP INDEX events_session_kind;
                     DROP INDEX runs_started;",
                )
                .expect("drop indexes");
            assert!(audit_indexes(&store).is_empty());
        }
        let reopened = Store::open(&db).expect("reopen store");
        assert_eq!(
            audit_indexes(&reopened),
            vec![
                "events_kind_at",
                "events_run_kind",
                "events_session_kind",
                "runs_started"
            ]
        );
        drop(reopened);
        let _ = std::fs::remove_dir_all(&root);
    }
}

#[cfg(test)]
mod concurrency_tests {
    use super::*;

    fn seed(store: &mut Store, id: &str) {
        store
            .create_session(&NewSession {
                id,
                runtime_id: "pi",
                title: id,
                model: "auto/fast",
                project_path: "",
                parent_id: "",
                branch_at: 0,
                allow_tools: false,
                tools: &[],
                agent_id: "",
                thinking: "",
                system_prompt: "",
                append_prompt: "",
                skills: &[],
                at: "2026-12-08T00:00:00Z",
            })
            .expect("create");
    }

    /// Two connections appending events at the same time must queue on the
    /// write lock (busy timeout) rather than fail with SQLITE_BUSY, and each
    /// session's seq must stay contiguous.
    #[test]
    fn concurrent_connections_append_events_without_busy_and_keep_seqs_contiguous() {
        let root = std::env::temp_dir().join(format!(
            "anvil-store-concurrent-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("scratch dir");
        let db = root.join("ledger.sqlite");
        {
            let mut setup = Store::open(&db).expect("setup store");
            seed(&mut setup, "s1");
            seed(&mut setup, "s2");
        }

        let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
        let mut handles = Vec::new();
        for session in ["s1", "s2"] {
            let db = db.clone();
            let barrier = barrier.clone();
            handles.push(std::thread::spawn(move || {
                let mut store = Store::open(&db).expect("worker store");
                barrier.wait();
                let mut seqs = Vec::new();
                for _ in 0..20 {
                    let event = store
                        .append_event(
                            session,
                            "r1",
                            EventKind::TextDelta,
                            &serde_json::json!({ "delta": "x" }),
                        )
                        .expect("append under concurrency");
                    seqs.push(event.seq);
                }
                seqs
            }));
        }
        for handle in handles {
            let seqs = handle.join().expect("join worker");
            assert_eq!(seqs, (1..=20).collect::<Vec<i64>>());
        }

        let check = Store::open(&db).expect("check store");
        for session in ["s1", "s2"] {
            let events = check.events(session).expect("events");
            let seqs: Vec<i64> = events.iter().map(|event| event.seq).collect();
            assert_eq!(seqs, (1..=20).collect::<Vec<i64>>());
        }
        drop(check);
        let _ = std::fs::remove_dir_all(&root);
    }
}

#[cfg(test)]
mod event_cursor_tests {
    use super::*;

    fn seed(store: &mut Store) {
        store
            .create_session(&NewSession {
                id: "s1",
                runtime_id: "pi",
                title: "cursor",
                model: "auto/fast",
                project_path: "D:/work/api",
                parent_id: "",
                branch_at: 0,
                allow_tools: true,
                tools: &[],
                agent_id: "",
                thinking: "",
                system_prompt: "",
                append_prompt: "",
                skills: &[],
                at: "2026-12-08T00:00:00Z",
            })
            .expect("create");
        for run in ["a", "a", "b", "b"] {
            store
                .append_event("s1", run, EventKind::TextDelta, &serde_json::json!({ "delta": run }))
                .expect("append");
        }
    }

    #[test]
    fn events_after_reads_only_the_tail_and_can_scope_one_run() {
        let mut store = Store::open_in_memory().expect("store");
        seed(&mut store);
        assert_eq!(store.latest_seq("s1").expect("latest"), 4);
        assert_eq!(store.latest_seq("missing").expect("latest"), 0);

        let tail: Vec<i64> = store
            .events_after("s1", 2, None)
            .expect("tail")
            .into_iter()
            .map(|event| event.seq)
            .collect();
        assert_eq!(tail, vec![3, 4]);

        let run: Vec<i64> = store
            .events_after("s1", 0, Some("b"))
            .expect("run")
            .into_iter()
            .map(|event| event.seq)
            .collect();
        assert_eq!(run, vec![3, 4]);
        assert_eq!(store.events_after("s1", 4, None).expect("empty").len(), 0);
    }
}

#[cfg(test)]
mod subagent_seal_tests {
    use super::*;

    const ASYNC_RUN: &str = "7552f957-0d68-4283-b77b-b4d6d1e395e2";

    fn seed(store: &mut Store) {
        store
            .create_session(&NewSession {
                id: "s1",
                runtime_id: "pi",
                title: "async seal",
                model: "auto/fast",
                project_path: "D:/work/api",
                parent_id: "",
                branch_at: 0,
                allow_tools: true,
                tools: &[],
                agent_id: "",
                thinking: "",
                system_prompt: "",
                append_prompt: "",
                skills: &[],
                at: "2026-12-26T00:00:00Z",
            })
            .expect("session");
        for id in ["r1", "r2"] {
            store
                .start_run(&Run {
                    id: id.into(),
                    session_id: "s1".into(),
                    status: RunStatus::Running,
                    started_at: "2026-12-26T00:00:00Z".into(),
                    ended_at: None,
                    error: None,
                    prompt: "go".into(),
                })
                .expect("run");
        }
    }

    fn observe(
        store: &mut Store,
        run_id: &str,
        payload: serde_json::Value,
    ) {
        store
            .append_event("s1", run_id, EventKind::SubAgent, &payload)
            .expect("observation");
    }

    fn interrupted_agents(store: &Store) -> Vec<String> {
        store
            .events("s1")
            .expect("events")
            .into_iter()
            .filter(|event| {
                event.kind == EventKind::SubAgent
                    && event.payload.get("status").and_then(serde_json::Value::as_str)
                        == Some("interrupted")
            })
            .filter_map(|event| {
                event
                    .payload
                    .get("agentId")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_string)
            })
            .collect()
    }

    /// PI-SUBAGENT-06 desktop defect: an async native child outlives its
    /// parent turn. Sealing the observations at turn end painted a live run as
    /// interrupted with "the run ended before the agent reported back", even
    /// though the host binding and the later notification own its state.
    #[test]
    fn async_children_are_not_sealed_at_turn_end_while_legacy_children_still_are() {
        let mut store = Store::open_in_memory().expect("store");
        seed(&mut store);
        observe(
            &mut store,
            "r1",
            serde_json::json!({
                "agentId": "call_1#0", "name": "scout", "status": "running", "phase": "started",
                "mode": "async", "operation": "single", "toolCallId": "call_1"
            }),
        );
        observe(
            &mut store,
            "r1",
            serde_json::json!({
                "agentId": ASYNC_RUN, "status": "running", "phase": "status",
                "mode": "async", "modeSource": "tool_receipt_async_dir", "operation": "single",
                "runId": ASYNC_RUN, "toolCallId": "call_1", "asyncReceipt": true
            }),
        );
        // A request that omitted `async` is still the same run through its
        // tool call: the receipt arrived asynchronously.
        observe(
            &mut store,
            "r1",
            serde_json::json!({
                "agentId": "call_2#0", "name": "implicit", "status": "running", "phase": "started",
                "mode": "unspecified", "toolCallId": "call_2"
            }),
        );
        observe(
            &mut store,
            "r1",
            serde_json::json!({
                "agentId": "66666666-6666-4666-8666-666666666666", "status": "running",
                "phase": "status", "mode": "async", "runId": "66666666-6666-4666-8666-666666666666",
                "toolCallId": "call_2", "asyncReceipt": true
            }),
        );
        // A foreground child that never reported back is the honest case the
        // seal exists for.
        observe(
            &mut store,
            "r1",
            serde_json::json!({
                "agentId": "call_legacy#0", "name": "worker", "status": "running", "phase": "started"
            }),
        );

        let sealed = store
            .seal_open_subagents(Some("r1"), "the run ended before the agent reported back")
            .expect("seal");
        assert_eq!(sealed, 1, "only the legacy foreground child is sealed");
        assert_eq!(interrupted_agents(&store), vec!["call_legacy#0"]);
        let error = store
            .events("s1")
            .expect("events")
            .into_iter()
            .find(|event| {
                event.payload.get("agentId").and_then(serde_json::Value::as_str)
                    == Some("call_legacy#0")
                    && event.payload.get("status").and_then(serde_json::Value::as_str)
                        == Some("interrupted")
            })
            .and_then(|event| {
                event
                    .payload
                    .get("error")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_string)
            })
            .expect("seal reason");
        assert_eq!(error, "the run ended before the agent reported back");

        // A restart sweep is the same mistake for an async child unless the
        // notification or host binding reported a terminal state; neither is
        // fabricated here.
        let sweep = store
            .seal_open_subagents(None, "process exited during the run")
            .expect("sweep");
        assert_eq!(sweep, 0, "no async row is invented as interrupted");
        assert_eq!(interrupted_agents(&store), vec!["call_legacy#0"]);
    }

    #[test]
    fn a_completed_or_failed_observation_is_left_alone() {
        let mut store = Store::open_in_memory().expect("store");
        seed(&mut store);
        observe(
            &mut store,
            "r1",
            serde_json::json!({
                "agentId": "call_1#0", "status": "completed", "phase": "completed"
            }),
        );
        observe(
            &mut store,
            "r1",
            serde_json::json!({
                "agentId": "call_1#1", "status": "failed", "phase": "failed"
            }),
        );
        assert_eq!(
            store
                .seal_open_subagents(Some("r1"), "the run ended before the agent reported back")
                .expect("seal"),
            0
        );
        assert!(interrupted_agents(&store).is_empty());
    }
}

#[cfg(test)]
mod memory_conclusion_tests {
    use super::*;

    fn seed_session(store: &mut Store, id: &str, title: &str) {
        store
            .create_session(&NewSession {
                id,
                runtime_id: "pi",
                title,
                model: "auto/fast",
                project_path: "D:/work",
                at: "2026-11-22T04:00:00Z",
                ..Default::default()
            })
            .expect("session");
    }

    #[test]
    fn record_session_conclusion_writes_updates_and_keeps_one_row() {
        let mut store = Store::open_in_memory().expect("store");
        seed_session(&mut store, "superbot", "超级 Bot");
        let at = "2026-11-22T04:00:00Z";
        let created = store
            .record_session_conclusion("superbot", "superbot", "  第一行\n第二行   结论  ", at)
            .expect("record")
            .expect("memory");
        assert_eq!(created.id, "session-memory:superbot");
        assert_eq!(created.scope, "session");
        assert_eq!(created.session_id, "superbot");
        assert_eq!(created.session_title, "超级 Bot");
        assert_eq!(created.agent_id, "superbot");
        assert_eq!(created.kind, "conclusion");
        assert_eq!(created.text, "第一行 第二行 结论");
        assert_eq!(created.source, "session");
        assert!(!created.pinned);
        assert!(created.enabled);

        let updated = store
            .record_session_conclusion("superbot", "superbot", "新结论", "2026-11-22T04:01:00Z")
            .expect("update")
            .expect("memory");
        assert_eq!(updated.id, "session-memory:superbot");
        assert_eq!(updated.text, "新结论");
        assert_eq!(updated.updated_at, "2026-11-22T04:01:00Z");
        let rows = store.memories(Some("session"), None).expect("rows");
        assert_eq!(rows.len(), 1, "one row per conversation, not per reply");
    }

    #[test]
    fn record_session_conclusion_respects_the_switch_and_never_overwrites_manual() {
        let mut store = Store::open_in_memory().expect("store");
        let at = "2026-11-22T04:00:00Z";
        let first = store
            .record_session_conclusion("superbot", "superbot", "第一版结论", at)
            .expect("record")
            .expect("memory");
        store
            .update_memory(
                &first.id,
                &MemoryPatch {
                    text: Some("我手改的结论".to_string()),
                    ..Default::default()
                },
                at,
            )
            .expect("manual edit");
        let manual = store.memory(&first.id).expect("manual");
        assert_eq!(manual.source, "manual");
        assert!(
            store
                .record_session_conclusion("superbot", "superbot", "机器结论", at)
                .expect("record")
                .is_none()
        );
        assert_eq!(store.memory(&first.id).expect("kept").text, "我手改的结论");

        store
            .set_memory_settings(None, Some(false))
            .expect("switch off");
        assert!(
            store
                .record_session_conclusion("other-session", "superbot", "不应写入", at)
                .expect("record")
                .is_none()
        );
        assert!(store.memory("session-memory:other-session").is_err());
        assert_eq!(store.memories(Some("session"), None).expect("rows").len(), 1);
    }

    #[test]
    fn record_session_conclusion_ignores_empty_text_and_caps_at_six_hundred_chars() {
        let mut store = Store::open_in_memory().expect("store");
        let at = "2026-11-22T04:00:00Z";
        assert!(
            store
                .record_session_conclusion("superbot", "superbot", " \n\t ", at)
                .expect("empty")
                .is_none()
        );
        assert!(store.memories(Some("session"), None).expect("rows").is_empty());
        let long = "字".repeat(900);
        let memory = store
            .record_session_conclusion("superbot", "superbot", &long, at)
            .expect("long")
            .expect("memory");
        assert_eq!(memory.text.chars().count(), 600);
    }
}

#[cfg(test)]
mod history_search_tests {
    use super::*;

    const AT: &str = "2026-11-20T00:00:00Z";

    fn open_session(store: &mut Store, id: &str, title: &str, project: &str, at: &str) {
        store
            .create_session(&NewSession {
                id,
                runtime_id: "pi",
                title,
                model: "auto/fast",
                project_path: project,
                parent_id: "",
                branch_at: 0,
                allow_tools: false,
                tools: &[],
                agent_id: "",
                thinking: "",
                system_prompt: "",
                append_prompt: "",
                skills: &[],
                at,
            })
            .expect("create session");
    }

    fn append(store: &mut Store, id: &str, role: Role, text: &str, at: &str) {
        store
            .append_message(id, None, role, text, at, None)
            .expect("append message");
    }

    fn message(session_id: &str, seq: i64, role: Role, text: &str, at: &str) -> Message {
        Message {
            id: format!("{session_id}:m{seq}"),
            session_id: session_id.to_string(),
            run_id: None,
            role,
            text: text.to_string(),
            seq,
            created_at: at.to_string(),
            meta: None,
        }
    }

    fn search_page(
        store: &Store,
        term: &str,
        limit: Option<usize>,
        cursor: Option<&str>,
        include_archived: bool,
    ) -> SessionPage {
        store
            .sessions(&SessionQuery {
                search: Some(term.to_string()),
                limit,
                cursor: cursor.map(str::to_string),
                include_archived,
                ..SessionQuery::default()
            })
            .expect("search sessions")
    }

    fn ids(page: &SessionPage) -> Vec<String> {
        page.sessions
            .iter()
            .map(|session| session.id.clone())
            .collect()
    }

    #[test]
    fn message_count_tracks_create_append_compaction_and_delete() {
        let mut store = Store::open_in_memory().expect("store");
        open_session(&mut store, "s1", "Alpha", "", AT);
        assert_eq!(store.session("s1").expect("s1").message_count, 0);

        append(&mut store, "s1", Role::User, "one", "2026-11-20T00:00:01Z");
        append(
            &mut store,
            "s1",
            Role::Assistant,
            "two",
            "2026-11-20T00:00:02Z",
        );
        assert_eq!(store.session("s1").expect("s1").message_count, 2);

        let compacted = vec![
            message("s1", 1, Role::User, "one", "2026-11-20T00:00:01Z"),
            message("s1", 2, Role::Assistant, "two", "2026-11-20T00:00:02Z"),
            message("s1", 3, Role::Assistant, "three", "2026-11-20T00:00:03Z"),
        ];
        store.replace_messages("s1", &compacted).expect("compact");
        assert_eq!(store.session("s1").expect("s1").message_count, 3);
        assert_eq!(store.messages("s1").expect("messages").len(), 3);

        let shrunk = vec![message(
            "s1",
            1,
            Role::Assistant,
            "summary",
            "2026-11-20T00:00:04Z",
        )];
        store.replace_messages("s1", &shrunk).expect("shrink");
        assert_eq!(store.session("s1").expect("s1").message_count, 1);

        store.delete_session("s1").expect("delete");
        assert!(matches!(store.session("s1"), Err(Error::NotFound(_))));
        assert!(store.messages("s1").expect("messages").is_empty());
    }

    #[test]
    fn old_ledger_migrates_message_counts_trigram_index_and_triggers() {
        let root = std::env::temp_dir().join(format!(
            "anvil-history-migration-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("scratch dir");
        let db = root.join("ledger.sqlite");
        {
            let connection = Connection::open(&db).expect("old ledger");
            connection
                .execute_batch(
                    "PRAGMA journal_mode = DELETE;
                     CREATE TABLE sessions (
                        id TEXT PRIMARY KEY,
                        runtime_id TEXT NOT NULL,
                        title TEXT NOT NULL,
                        status TEXT NOT NULL,
                        native_id TEXT NOT NULL DEFAULT '',
                        model TEXT NOT NULL DEFAULT '',
                        project_path TEXT NOT NULL DEFAULT '',
                        parent_id TEXT NOT NULL DEFAULT '',
                        branch_at INTEGER NOT NULL DEFAULT 0,
                        allow_tools INTEGER NOT NULL DEFAULT 0,
                        tools TEXT NOT NULL DEFAULT '',
                        agent_id TEXT NOT NULL DEFAULT '',
                        thinking TEXT NOT NULL DEFAULT '',
                        system_prompt TEXT NOT NULL DEFAULT '',
                        append_prompt TEXT NOT NULL DEFAULT '',
                        skills TEXT NOT NULL DEFAULT '',
                        pinned INTEGER NOT NULL DEFAULT 0,
                        archived INTEGER NOT NULL DEFAULT 0,
                        created_at TEXT NOT NULL,
                        updated_at TEXT NOT NULL,
                        preview TEXT NOT NULL DEFAULT ''
                    );
                    CREATE TABLE messages (
                        id TEXT PRIMARY KEY,
                        session_id TEXT NOT NULL,
                        run_id TEXT,
                        role TEXT NOT NULL,
                        text TEXT NOT NULL,
                        seq INTEGER NOT NULL,
                        created_at TEXT NOT NULL,
                        meta TEXT,
                        UNIQUE (session_id, seq),
                        FOREIGN KEY (session_id) REFERENCES sessions (id) ON DELETE CASCADE
                    );
                    CREATE INDEX messages_order ON messages (session_id, seq);
                    INSERT INTO sessions (id, runtime_id, title, status, created_at, updated_at)
                    VALUES
                        ('s1', 'pi', 'Alpha', 'idle', '2026-11-01T00:00:00Z', '2026-11-01T00:00:00Z'),
                        ('s2', 'pi', 'Beta', 'idle', '2026-11-01T00:00:01Z', '2026-11-01T00:00:01Z'),
                        ('s3', 'pi', 'Gamma', 'idle', '2026-11-01T00:00:02Z', '2026-11-01T00:00:02Z');
                    INSERT INTO messages (id, session_id, role, text, seq, created_at)
                    VALUES
                        ('s1:m1', 's1', 'user', 'legacy-needle one', 1, '2026-11-01T00:00:00Z'),
                        ('s1:m2', 's1', 'assistant', 'plain answer', 2, '2026-11-01T00:00:00Z'),
                        ('s1:m3', 's1', 'user', 'last question', 3, '2026-11-01T00:00:00Z'),
                        ('s2:m1', 's2', 'user', 'legacy-needle two', 1, '2026-11-01T00:00:01Z');",
                )
                .expect("old schema");
        }

        {
            let store = Store::open(&db).expect("migrated store");
            assert_eq!(store.session("s1").expect("s1").message_count, 3);
            assert_eq!(store.session("s2").expect("s2").message_count, 1);
            assert_eq!(store.session("s3").expect("s3").message_count, 0);

            let page = search_page(&store, "legacy-needle", None, None, false);
            assert_eq!(page.total, 2);
            assert_eq!(ids(&page), vec!["s2".to_string(), "s1".to_string()]);

            // Opening created the index and maintenance triggers too.
            let index: i64 = store
                .raw()
                .query_row(
                    "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name = 'sessions_archive_order'",
                    [],
                    |row| row.get(0),
                )
                .expect("index");
            assert_eq!(index, 1);
        }

        // Reopening must not double-count or re-index anything.
        {
            let mut store = Store::open(&db).expect("reopened store");
            assert_eq!(store.session("s1").expect("s1").message_count, 3);
            assert_eq!(store.session("s2").expect("s2").message_count, 1);
            let page = search_page(&store, "legacy-needle", None, None, false);
            assert_eq!(page.total, 2);
            assert_eq!(ids(&page), vec!["s2".to_string(), "s1".to_string()]);

            append(
                &mut store,
                "s3",
                Role::User,
                "reopen-fresh-needle",
                "2026-11-02T00:00:00Z",
            );
            assert_eq!(store.session("s3").expect("s3").message_count, 1);
            let fresh = search_page(&store, "reopen-fresh-needle", None, None, false);
            assert_eq!(ids(&fresh), vec!["s3".to_string()]);
            store
                .raw()
                .execute_batch("INSERT INTO messages_fts(messages_fts) VALUES('integrity-check')")
                .expect("fts integrity");
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn trigram_search_matches_chinese_english_case_quotes_and_punctuation() {
        let mut store = Store::open_in_memory().expect("store");
        open_session(&mut store, "en", "English", "", AT);
        append(
            &mut store,
            "en",
            Role::User,
            "The Migration Plan uses PostgreSQL 16 and FTS5.",
            "2026-11-20T00:00:01Z",
        );
        open_session(&mut store, "zh", "Chinese", "", AT);
        append(
            &mut store,
            "zh",
            Role::User,
            "请帮我检查历史会话检索性能与迁移计划。",
            "2026-11-20T00:00:02Z",
        );
        open_session(&mut store, "punct", "Punctuation", "", AT);
        append(
            &mut store,
            "punct",
            Role::User,
            "Build C++ (beta) \"quoted\" 100%_done parser",
            "2026-11-20T00:00:03Z",
        );

        for (term, expected) in [
            ("PostgreSQL", "en"),
            ("postgresql", "en"),
            ("Migration Plan", "en"),
            ("历史会话检索", "zh"),
            ("迁移计划", "zh"),
            ("C++", "punct"),
            ("\"quoted\"", "punct"),
            ("100%_done", "punct"),
            ("beta", "punct"),
        ] {
            let page = search_page(&store, term, None, None, false);
            assert_eq!(ids(&page), vec![expected.to_string()], "term {term:?}");
            assert_eq!(page.total, 1, "term {term:?}");
        }

        // FTS syntax and SQL metacharacters stay literal, bound parameters.
        for harmless in ["\"\"\"", "(%x", "%%%x", "'); DROP TABLE messages; --", "a\"b"] {
            let page = search_page(&store, harmless, None, None, false);
            assert!(page.sessions.is_empty(), "term {harmless:?}: {:?}", ids(&page));
        }
        let intact = store
            .raw()
            .query_row("SELECT COUNT(*) FROM messages", [], |row| row.get::<_, i64>(0))
            .expect("messages table intact");
        assert_eq!(intact, 3);
    }

    #[test]
    fn search_falls_back_to_like_when_the_fts_table_is_missing() {
        let mut store = Store::open_in_memory().expect("store");
        open_session(&mut store, "s1", "Alpha", "", AT);
        append(
            &mut store,
            "s1",
            Role::User,
            "fallback-needle text",
            "2026-11-20T00:00:01Z",
        );
        store
            .raw()
            .execute_batch("DROP TABLE messages_fts")
            .expect("drop fts");
        let page = search_page(&store, "fallback-needle", None, None, false);
        assert_eq!(ids(&page), vec!["s1".to_string()]);
        assert_eq!(page.total, 1);
    }

    #[test]
    fn short_search_terms_fall_back_to_like() {
        let mut store = Store::open_in_memory().expect("store");
        open_session(&mut store, "zh", "S1", "", AT);
        append(
            &mut store,
            "zh",
            Role::User,
            "你好世界",
            "2026-11-20T00:00:01Z",
        );
        open_session(&mut store, "punct", "S2", "", AT);
        append(
            &mut store,
            "punct",
            Role::User,
            "Build C++ parser",
            "2026-11-20T00:00:02Z",
        );
        open_session(&mut store, "ascii", "S3", "", AT);
        append(
            &mut store,
            "ascii",
            Role::User,
            "Alpha Beta Gamma",
            "2026-11-20T00:00:03Z",
        );

        for (term, expected) in [("你好", "zh"), ("C+", "punct"), ("Al", "ascii")] {
            let page = search_page(&store, term, None, None, false);
            assert_eq!(ids(&page), vec![expected.to_string()], "term {term:?}");
            assert_eq!(page.total, 1, "term {term:?}");
        }
        assert!(search_page(&store, "ZZ", None, None, false)
            .sessions
            .is_empty());
    }

    #[test]
    fn search_matches_title_preview_and_message_text() {
        let mut store = Store::open_in_memory().expect("store");
        open_session(&mut store, "title-hit", "Quarterly roadmap review", "", AT);
        open_session(&mut store, "preview-hit", "T2", "", AT);
        append(
            &mut store,
            "preview-hit",
            Role::Assistant,
            "preview mentions roadmap right here",
            "2026-11-20T00:00:02Z",
        );
        open_session(&mut store, "message-hit", "T3", "", AT);
        append(
            &mut store,
            "message-hit",
            Role::User,
            "message mentions roadmap in the body",
            "2026-11-20T00:00:03Z",
        );

        let page = search_page(&store, "roadmap", None, None, false);
        assert_eq!(page.total, 3);
        let mut found = ids(&page);
        found.sort();
        assert_eq!(found, vec!["message-hit", "preview-hit", "title-hit"]);
    }

    #[test]
    fn empty_search_lists_recent_sessions_in_order() {
        let mut store = Store::open_in_memory().expect("store");
        open_session(&mut store, "old", "Old", "", "2026-11-20T00:00:01Z");
        open_session(&mut store, "new", "New", "", "2026-11-20T00:00:03Z");
        open_session(&mut store, "pinned", "Pinned", "", "2026-11-20T00:00:00Z");
        store
            .set_pinned("pinned", true, "2026-11-20T00:00:00Z")
            .expect("pin");
        open_session(&mut store, "archived", "Archived", "", "2026-11-20T00:00:04Z");
        store
            .set_archived("archived", true, "2026-11-20T00:00:04Z")
            .expect("archive");

        let recent = store
            .sessions(&SessionQuery::default())
            .expect("recent list");
        assert_eq!(recent.total, 3);
        assert_eq!(
            ids(&recent),
            vec!["pinned".to_string(), "new".to_string(), "old".to_string()]
        );

        let blank = search_page(&store, "   ", None, None, false);
        assert_eq!(blank.total, 3);
        assert_eq!(ids(&blank), ids(&recent));

        let everything = store
            .sessions(&SessionQuery {
                include_archived: true,
                ..SessionQuery::default()
            })
            .expect("with archived");
        assert_eq!(everything.total, 4);
        assert_eq!(
            ids(&everything),
            vec![
                "pinned".to_string(),
                "archived".to_string(),
                "new".to_string(),
                "old".to_string()
            ]
        );
    }

    #[test]
    fn search_total_and_cursor_paging_stay_exact_with_fts() {
        let mut store = Store::open_in_memory().expect("store");
        for index in 1..=5 {
            let id = format!("m{index}");
            let at = format!("2026-11-20T00:00:0{index}Z");
            open_session(&mut store, &id, &format!("Session {index}"), "", &at);
            append(
                &mut store,
                &id,
                Role::User,
                &format!("shared-term-2026 message in {id}"),
                &at,
            );
        }
        store
            .set_pinned("m3", true, "2026-11-20T00:00:03Z")
            .expect("pin");
        open_session(&mut store, "m6", "Session 6", "", "2026-11-20T00:00:06Z");
        append(
            &mut store,
            "m6",
            Role::User,
            "shared-term-2026 message in m6",
            "2026-11-20T00:00:06Z",
        );
        store
            .set_archived("m6", true, "2026-11-20T00:00:06Z")
            .expect("archive");
        open_session(&mut store, "n1", "Other", "", "2026-11-20T00:00:07Z");
        append(
            &mut store,
            "n1",
            Role::User,
            "unrelated text",
            "2026-11-20T00:00:07Z",
        );

        let first = search_page(&store, "shared-term-2026", Some(2), None, false);
        assert_eq!(first.total, 5);
        assert_eq!(ids(&first), vec!["m3".to_string(), "m5".to_string()]);
        let cursor = first.next_cursor.expect("first cursor");

        let second = search_page(
            &store,
            "shared-term-2026",
            Some(2),
            Some(&cursor),
            false,
        );
        // The cursor is part of the count predicate, matching the old query:
        // total on a later page counts rows still ahead of the cursor.
        assert_eq!(second.total, 3);
        assert_eq!(ids(&second), vec!["m4".to_string(), "m2".to_string()]);
        let cursor = second.next_cursor.expect("second cursor");

        let third = search_page(
            &store,
            "shared-term-2026",
            Some(2),
            Some(&cursor),
            false,
        );
        assert_eq!(third.total, 1);
        assert_eq!(ids(&third), vec!["m1".to_string()]);
        assert!(third.next_cursor.is_none());

        let with_archived = search_page(&store, "shared-term-2026", None, None, true);
        assert_eq!(with_archived.total, 6);
        assert_eq!(
            ids(&with_archived),
            vec![
                "m3".to_string(),
                "m6".to_string(),
                "m5".to_string(),
                "m4".to_string(),
                "m2".to_string(),
                "m1".to_string()
            ]
        );
    }

    #[test]
    fn fts_and_counts_follow_replace_delete_and_text_update() {
        let mut store = Store::open_in_memory().expect("store");
        open_session(&mut store, "s1", "Alpha", "", AT);
        append(
            &mut store,
            "s1",
            Role::User,
            "original-needle",
            "2026-11-20T00:00:01Z",
        );
        assert_eq!(
            ids(&search_page(&store, "original-needle", None, None, false)),
            vec!["s1".to_string()]
        );

        store
            .replace_messages(
                "s1",
                &[message(
                    "s1",
                    1,
                    Role::Assistant,
                    "compacted-needle",
                    "2026-11-20T00:00:02Z",
                )],
            )
            .expect("replace");
        assert_eq!(store.session("s1").expect("s1").message_count, 1);
        assert!(search_page(&store, "original-needle", None, None, false)
            .sessions
            .is_empty());
        assert_eq!(
            ids(&search_page(&store, "compacted-needle", None, None, false)),
            vec!["s1".to_string()]
        );

        store
            .raw()
            .execute(
                "UPDATE messages SET text = ?1 WHERE session_id = 's1'",
                params!["updated-needle"],
            )
            .expect("update text");
        assert!(search_page(&store, "compacted-needle", None, None, false)
            .sessions
            .is_empty());
        assert_eq!(
            ids(&search_page(&store, "updated-needle", None, None, false)),
            vec!["s1".to_string()]
        );
        assert_eq!(store.session("s1").expect("s1").message_count, 1);

        store.delete_session("s1").expect("delete");
        assert!(search_page(&store, "updated-needle", None, None, false)
            .sessions
            .is_empty());
        store
            .raw()
            .execute_batch("INSERT INTO messages_fts(messages_fts) VALUES('integrity-check')")
            .expect("fts integrity after delete");

        open_session(&mut store, "s2", "Beta", "", AT);
        append(
            &mut store,
            "s2",
            Role::User,
            "fresh-text",
            "2026-11-20T00:00:03Z",
        );
        assert!(search_page(&store, "updated-needle", None, None, false)
            .sessions
            .is_empty());
        assert_eq!(
            ids(&search_page(&store, "fresh-text", None, None, false)),
            vec!["s2".to_string()]
        );
    }

    #[test]
    fn projects_are_unchanged_by_the_history_optimizations() {
        let mut store = Store::open_in_memory().expect("store");
        open_session(&mut store, "s1", "Alpha", "D:/work/alpha", "2026-11-20T00:00:01Z");
        open_session(&mut store, "s2", "Beta", "D:/work/alpha", "2026-11-20T00:00:02Z");
        store
            .set_archived("s2", true, "2026-11-20T00:00:02Z")
            .expect("archive");
        open_session(&mut store, "s3", "Gamma", "D:/work/beta", "2026-11-20T00:00:03Z");
        append(
            &mut store,
            "s1",
            Role::User,
            "project searchable text",
            "2026-11-20T00:00:04Z",
        );

        let projects = store.projects().expect("projects");
        assert_eq!(projects.len(), 2);
        let alpha = projects
            .iter()
            .find(|project| project.path == "D:/work/alpha")
            .expect("alpha");
        assert_eq!(alpha.session_count, 1);
        assert_eq!(alpha.last_updated, "2026-11-20T00:00:04Z");
        let beta = projects
            .iter()
            .find(|project| project.path == "D:/work/beta")
            .expect("beta");
        assert_eq!(beta.session_count, 1);
        assert_eq!(beta.last_updated, "2026-11-20T00:00:03Z");
    }

    #[test]
    fn history_list_and_count_query_plans_use_the_archive_order_index() {
        let store = Store::open_in_memory().expect("store");
        let query = SessionQuery::default().normalized();
        let (where_clause, args) = session_filters(&query, false);

        let list_sql = format!(
            "EXPLAIN QUERY PLAN {SESSION_SELECT}{where_clause} ORDER BY s.pinned DESC, s.updated_at DESC, s.id DESC LIMIT 51"
        );
        let list_plan = plan_details(&store, &list_sql, args.clone());
        assert!(
            list_plan
                .iter()
                .any(|detail| detail.contains("sessions_archive_order")),
            "list plan: {list_plan:?}"
        );

        let count_sql = format!("EXPLAIN QUERY PLAN SELECT COUNT(*) FROM sessions s{where_clause}");
        let count_plan = plan_details(&store, &count_sql, args);
        assert!(
            count_plan
                .iter()
                .any(|detail| detail.contains("COVERING INDEX sessions_archive_order")),
            "count plan: {count_plan:?}"
        );

        let search_query = SessionQuery {
            search: Some("long-term-query".to_string()),
            ..SessionQuery::default()
        }
        .normalized();
        let (search_where, search_args) = session_filters(&search_query, true);
        let search_sql = format!(
            "EXPLAIN QUERY PLAN {SESSION_SELECT}{search_where} ORDER BY s.pinned DESC, s.updated_at DESC, s.id DESC LIMIT 51"
        );
        let search_plan = plan_details(&store, &search_sql, search_args);
        assert!(
            search_plan
                .iter()
                .any(|detail| detail.contains("messages_fts")),
            "search plan: {search_plan:?}"
        );
    }

    fn plan_details(
        store: &Store,
        sql: &str,
        args: Vec<rusqlite::types::Value>,
    ) -> Vec<String> {
        let mut statement = store.raw().prepare(sql).expect("explain");
        let rows = statement
            .query_map(rusqlite::params_from_iter(args), |row| row.get::<_, String>(3))
            .expect("plan rows");
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .expect("collect plan")
    }
}
