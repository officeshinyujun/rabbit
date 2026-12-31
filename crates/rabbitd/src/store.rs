//! SQLite persistence. Rows hold the protocol types as JSON; no skill or mode
//! file content is ever stored.

use std::path::Path;

use rabbit_protocol::{ItemId, ModeApplication, Project, SessionId, SessionSummary, TimelineItem};
use rusqlite::{Connection, OptionalExtension, Result, params};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

const SCHEMA: &str = "
PRAGMA journal_mode = WAL;
PRAGMA synchronous = NORMAL;
CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS projects (id TEXT PRIMARY KEY, data TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS sessions (id TEXT PRIMARY KEY, data TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS items (
    session TEXT NOT NULL, id TEXT NOT NULL, ord INTEGER NOT NULL, data TEXT NOT NULL,
    PRIMARY KEY (session, id));
CREATE INDEX IF NOT EXISTS items_order ON items (session, ord);
CREATE TABLE IF NOT EXISTS deliveries (session TEXT NOT NULL, turn INTEGER NOT NULL, data TEXT NOT NULL);
";

/// A session and what the daemon needs to resume it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionRow {
    pub summary: SessionSummary,
    /// `claude --resume` id.
    pub harness_session: Option<String>,
    /// Number of the last started turn.
    pub turn: u32,
    /// Mockup files already listed.
    #[serde(default)]
    pub seen: Vec<SeenFile>,
    /// File behind each mockup of the current stage.
    #[serde(default)]
    pub stage_files: Vec<String>,
    /// A line from the app to put before the next message.
    #[serde(default)]
    pub notice: Option<String>,
    /// Git tree of the project when the first turn started.
    #[serde(default)]
    pub diff_base: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SeenFile {
    pub file: String,
    pub len: u64,
    /// Nanoseconds, as text: JSON numbers stop at 64 bits.
    pub modified: String,
}

pub struct Store {
    db: Connection,
}

fn json<T: Serialize>(value: &T) -> String {
    serde_json::to_string(value).expect("protocol types serialize")
}

fn parse<T: DeserializeOwned>(text: String) -> Result<T> {
    serde_json::from_str(&text).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(e))
    })
}

impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        let db = Connection::open(path)?;
        db.execute_batch(SCHEMA)?;
        Ok(Self { db })
    }

    /// The stored value, or `default` after storing it.
    pub fn meta(&self, key: &str, default: &str) -> Result<String> {
        self.db.execute(
            "INSERT OR IGNORE INTO meta VALUES (?1, ?2)",
            params![key, default],
        )?;
        self.db
            .query_row("SELECT value FROM meta WHERE key = ?1", [key], |r| r.get(0))
    }

    pub fn set_meta(&self, key: &str, value: &str) -> Result<()> {
        self.db.execute(
            "INSERT INTO meta VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = ?2",
            params![key, value],
        )?;
        Ok(())
    }

    fn all<T: DeserializeOwned>(&self, sql: &str) -> Result<Vec<T>> {
        let mut statement = self.db.prepare(sql)?;
        let rows = statement.query_map([], |r| r.get(0))?;
        rows.map(|row| parse(row?)).collect()
    }

    pub fn projects(&self) -> Result<Vec<Project>> {
        self.all("SELECT data FROM projects ORDER BY rowid")
    }

    pub fn save_project(&self, project: &Project) -> Result<()> {
        self.db.execute(
            "INSERT INTO projects VALUES (?1, ?2) ON CONFLICT (id) DO UPDATE SET data = ?2",
            params![project.id.0, json(project)],
        )?;
        Ok(())
    }

    pub fn sessions(&self) -> Result<Vec<SessionRow>> {
        self.all("SELECT data FROM sessions ORDER BY rowid")
    }

    pub fn save_session(&self, row: &SessionRow) -> Result<()> {
        self.db.execute(
            "INSERT INTO sessions VALUES (?1, ?2) ON CONFLICT (id) DO UPDATE SET data = ?2",
            params![row.summary.id.0, json(row)],
        )?;
        Ok(())
    }

    /// The session, its timeline and its delivery records.
    pub fn delete_session(&self, session: &SessionId) -> Result<()> {
        let all = self.db.unchecked_transaction()?;
        all.execute("DELETE FROM sessions WHERE id = ?1", [&session.0])?;
        all.execute("DELETE FROM items WHERE session = ?1", [&session.0])?;
        all.execute("DELETE FROM deliveries WHERE session = ?1", [&session.0])?;
        all.commit()
    }

    /// Insert at the end of the timeline, or replace in place.
    pub fn save_item(&self, session: &SessionId, item: &TimelineItem) -> Result<()> {
        self.db.execute(
            "INSERT INTO items VALUES (?1, ?2,
                 (SELECT COALESCE(MAX(ord), 0) + 1 FROM items WHERE session = ?1), ?3)
             ON CONFLICT (session, id) DO UPDATE SET data = ?3",
            params![session.0, item.id.0, json(item)],
        )?;
        Ok(())
    }

    /// A queued message takes its place at the end when its turn starts.
    pub fn move_to_end(&self, session: &SessionId, item: &ItemId) -> Result<()> {
        self.db.execute(
            "UPDATE items SET ord = (SELECT MAX(ord) + 1 FROM items WHERE session = ?1)
             WHERE session = ?1 AND id = ?2",
            params![session.0, item.0],
        )?;
        Ok(())
    }

    pub fn items(&self, session: &SessionId) -> Result<Vec<TimelineItem>> {
        let mut statement = self
            .db
            .prepare("SELECT data FROM items WHERE session = ?1 ORDER BY ord")?;
        let rows = statement.query_map([&session.0], |r| r.get(0))?;
        rows.map(|row| parse(row?)).collect()
    }

    /// Up to `limit` items before `before` (or the latest), oldest first, and
    /// whether older ones remain. `None` when `before` does not exist.
    pub fn page(
        &self,
        session: &SessionId,
        before: Option<&ItemId>,
        limit: u32,
    ) -> Result<Option<(Vec<TimelineItem>, bool)>> {
        let end: i64 = match before {
            None => i64::MAX,
            Some(item) => {
                let ord = self
                    .db
                    .query_row(
                        "SELECT ord FROM items WHERE session = ?1 AND id = ?2",
                        params![session.0, item.0],
                        |r| r.get(0),
                    )
                    .optional()?;
                match ord {
                    Some(ord) => ord,
                    None => return Ok(None),
                }
            }
        };
        let mut statement = self.db.prepare(
            "SELECT data FROM items WHERE session = ?1 AND ord < ?2 ORDER BY ord DESC LIMIT ?3",
        )?;
        let rows = statement.query_map(params![session.0, end, limit + 1], |r| r.get(0))?;
        let mut items = rows
            .map(|row| parse(row?))
            .collect::<Result<Vec<TimelineItem>>>()?;
        let has_more = items.len() > limit as usize;
        items.truncate(limit as usize);
        items.reverse();
        Ok(Some((items, has_more)))
    }

    pub fn record_delivery(&self, session: &SessionId, record: &ModeApplication) -> Result<()> {
        self.db.execute(
            "INSERT INTO deliveries VALUES (?1, ?2, ?3)",
            params![session.0, record.turn, json(record)],
        )?;
        Ok(())
    }
}
