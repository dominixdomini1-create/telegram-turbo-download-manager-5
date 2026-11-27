//! Embedded SQLite persistence (WAL mode) storing settings, task states, and completed download history.
//! - Uses an atomic transaction for recording history + deleting completed tasks (V3-MED-02 fixed).
//! - Surfaces settings/history/task read errors explicitly instead of silently defaulting (V3-MED-04 fixed).

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppSettings {
    pub download_dir: String,
    pub max_concurrent: usize,
    pub global_workers: usize,
    pub language: String,
    pub theme: String,
    pub notifications: bool,
    pub verify_sha256: bool,
}

impl Default for AppSettings {
    fn default() -> Self {
        let default_dir = std::env::var("USERPROFILE")
            .or_else(|_| std::env::var("HOME"))
            .map(|h| {
                PathBuf::from(h)
                    .join("Downloads")
                    .join("TelegramTurbo")
                    .display()
                    .to_string()
            })
            .unwrap_or_else(|_| "Downloads".into());
        Self {
            download_dir: default_dir,
            max_concurrent: 3,
            global_workers: 12,
            language: "ar".into(),
            theme: "dark".into(),
            notifications: true,
            verify_sha256: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PersistedTask {
    pub id: String,
    pub chat_id: i64,
    pub message_id: i32,
    pub filename: String,
    pub dest_path: String,
    pub size_bytes: u64,
    pub state: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HistoryRecord {
    pub id: String,
    pub filename: String,
    pub dest_path: String,
    pub size_bytes: u64,
    pub sha256: Option<String>,
    pub avg_speed_bps: f64,
    pub completed_at: i64,
}

pub struct AppDb {
    conn: Mutex<Connection>,
}

impl AppDb {
    pub fn open(path: &Path) -> Result<Self, String> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let conn = Connection::open(path).map_err(|e| e.to_string())?;
        conn.execute_batch(
            "PRAGMA journal_mode=WAL;
             PRAGMA synchronous=NORMAL;
             CREATE TABLE IF NOT EXISTS settings (
                 id INTEGER PRIMARY KEY CHECK (id = 1),
                 json TEXT NOT NULL
             );
             CREATE TABLE IF NOT EXISTS tasks (
                 id TEXT PRIMARY KEY,
                 chat_id INTEGER NOT NULL,
                 message_id INTEGER NOT NULL,
                 filename TEXT NOT NULL,
                 dest_path TEXT NOT NULL,
                 size_bytes INTEGER NOT NULL,
                 state TEXT NOT NULL
             );
             CREATE TABLE IF NOT EXISTS history (
                 id TEXT PRIMARY KEY,
                 filename TEXT NOT NULL,
                 dest_path TEXT NOT NULL,
                 size_bytes INTEGER NOT NULL,
                 sha256 TEXT,
                 avg_speed_bps REAL NOT NULL,
                 completed_at INTEGER NOT NULL
             );",
        )
        .map_err(|e| e.to_string())?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    /// Returns `Ok(Default)` ONLY when no settings row exists yet; surfaces DB or JSON errors explicitly (V3-MED-04).
    pub fn load_settings(&self) -> Result<AppSettings, String> {
        let conn = self.conn.lock().unwrap();
        match conn.query_row("SELECT json FROM settings WHERE id = 1", [], |r| {
            r.get::<_, String>(0)
        }) {
            Ok(json) => serde_json::from_str(&json)
                .map_err(|e| format!("Corrupt settings JSON in SQLite: {e}")),
            Err(rusqlite::Error::QueryReturnedNoRows) => Ok(AppSettings::default()),
            Err(e) => Err(format!("Failed reading settings from SQLite: {e}")),
        }
    }

    pub fn save_settings(&self, s: &AppSettings) -> Result<(), String> {
        let json = serde_json::to_string(s).map_err(|e| e.to_string())?;
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO settings (id, json) VALUES (1, ?1)
             ON CONFLICT(id) DO UPDATE SET json = excluded.json",
            params![json],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn upsert_task(&self, t: &PersistedTask) -> Result<(), String> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT OR REPLACE INTO tasks (id, chat_id, message_id, filename, dest_path, size_bytes, state)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![t.id, t.chat_id, t.message_id, t.filename, t.dest_path, t.size_bytes as i64, t.state],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn update_task_state(&self, id: &str, state: &str) -> Result<(), String> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE tasks SET state = ?2 WHERE id = ?1",
            params![id, state],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn delete_task(&self, id: &str) -> Result<(), String> {
        let conn = self.conn.lock().unwrap();
        conn.execute("DELETE FROM tasks WHERE id = ?1", params![id])
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    /// Atomically inserts the completed history record and removes the pending task in ONE transaction (V3-MED-02 fixed).
    pub fn complete_task_atomically(&self, rec: &HistoryRecord) -> Result<(), String> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn
            .transaction()
            .map_err(|e| format!("Failed starting transaction: {e}"))?;
        tx.execute(
            "INSERT OR REPLACE INTO history
             (id, filename, dest_path, size_bytes, sha256, avg_speed_bps, completed_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                rec.id,
                rec.filename,
                rec.dest_path,
                rec.size_bytes as i64,
                rec.sha256,
                rec.avg_speed_bps,
                rec.completed_at
            ],
        )
        .map_err(|e| format!("Failed inserting history record: {e}"))?;
        tx.execute("DELETE FROM tasks WHERE id = ?1", params![rec.id])
            .map_err(|e| format!("Failed deleting completed task: {e}"))?;
        tx.commit()
            .map_err(|e| format!("Failed committing completion transaction: {e}"))?;
        Ok(())
    }

    pub fn list_pending_tasks(&self) -> Result<Vec<PersistedTask>, String> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn
            .prepare(
                "SELECT id, chat_id, message_id, filename, dest_path, size_bytes, state FROM tasks",
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |r| {
                Ok(PersistedTask {
                    id: r.get(0)?,
                    chat_id: r.get(1)?,
                    message_id: r.get(2)?,
                    filename: r.get(3)?,
                    dest_path: r.get(4)?,
                    size_bytes: r.get::<_, i64>(5)?.max(0) as u64,
                    state: r.get(6)?,
                })
            })
            .map_err(|e| e.to_string())?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|e| format!("Corrupt task row in SQLite: {e}"))
    }

    pub fn list_history(&self, limit: usize) -> Result<Vec<HistoryRecord>, String> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn
            .prepare(
                "SELECT id, filename, dest_path, size_bytes, sha256, avg_speed_bps, completed_at
                 FROM history ORDER BY completed_at DESC LIMIT ?1",
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map(params![limit as i64], |r| {
                Ok(HistoryRecord {
                    id: r.get(0)?,
                    filename: r.get(1)?,
                    dest_path: r.get(2)?,
                    size_bytes: r.get::<_, i64>(3)?.max(0) as u64,
                    sha256: r.get(4)?,
                    avg_speed_bps: r.get(5)?,
                    completed_at: r.get(6)?,
                })
            })
            .map_err(|e| e.to_string())?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|e| format!("Corrupt history row in SQLite: {e}"))
    }
}
