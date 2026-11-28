//! Embedded SQLite persistence (WAL mode) storing settings, task states, completed download
//! history, and non-secret Telegram account metadata.
//!
//! V12 Hardening:
//! - Versioned transactional SQLite migrations (`PRAGMA user_version` + `schema_migrations`).
//! - Automatic pre-migration backup (`turbo.sqlite3.pre-v12.bak`) whenever upgrading an existing
//!   V10/V11 database so user history, pending tasks, and settings are never lost.
//! - `account_meta` stores ONLY non-secret account profile fields (`api_id`, `account_id`,
//!   `first_name`, `username`, `phone`, `session_version`, `last_restored_at`). Secret `api_hash`
//!   and Telegram auth keys are NEVER stored in SQLite (Win32 DPAPI vaults only).

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use turbo_engine::chunk::CHUNK_SIZE_512K;

pub const CURRENT_SCHEMA_VERSION: i32 = 3;

/// Deterministic restore action for a persisted SQLite task on application startup.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RestorePolicyAction {
    /// Automatically enqueue and start downloading (only when `auto_resume == true`).
    RestoreQueued,
    /// Restore into the download list in Paused state without starting network I/O.
    RestorePaused,
    /// Terminal task (`cancelled` or `completed`) that should be pruned from `tasks`.
    SkipAndCleanup,
}

/// Evaluates startup task restoration policy from persisted SQLite `state` and `auto_resume`:
/// - `queued` / `running` -> `RestoreQueued` when `auto_resume == true`, else `RestorePaused`
/// - `paused` -> ALWAYS `RestorePaused` (respects explicit user pause across restarts/offline days)
/// - `failed` -> `RestorePaused` (safe non-looping policy; user can click Resume after reviewing)
/// - `cancelled` / `completed` -> `SkipAndCleanup`
pub fn classify_restored_task_action(state: &str, auto_resume: bool) -> RestorePolicyAction {
    match state.trim().to_ascii_lowercase().as_str() {
        "cancelled" | "completed" => RestorePolicyAction::SkipAndCleanup,
        "paused" | "failed" => RestorePolicyAction::RestorePaused,
        _ => {
            if auto_resume {
                RestorePolicyAction::RestoreQueued
            } else {
                RestorePolicyAction::RestorePaused
            }
        }
    }
}

fn default_chunk_size_bytes() -> u64 {
    CHUNK_SIZE_512K
}
fn default_worker_mode() -> String {
    "adaptive".into()
}
fn default_fixed_workers() -> usize {
    4
}
fn default_adaptive_min_workers() -> usize {
    1
}
fn default_adaptive_max_workers() -> usize {
    12
}
fn default_max_retries() -> u32 {
    5
}
fn default_auto_resume() -> bool {
    true
}
fn default_log_level() -> String {
    "info".into()
}
fn default_perf_monitoring() -> bool {
    true
}
fn default_organize_by_channel() -> bool {
    false
}
fn default_download_photos() -> bool {
    true
}
fn default_download_albums() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppSettings {
    pub download_dir: String,
    pub max_concurrent: usize,
    pub global_workers: usize,
    #[serde(default = "default_chunk_size_bytes")]
    pub chunk_size_bytes: u64,
    #[serde(default = "default_worker_mode")]
    pub worker_mode: String,
    #[serde(default = "default_fixed_workers")]
    pub fixed_workers: usize,
    #[serde(default = "default_adaptive_min_workers")]
    pub adaptive_min_workers: usize,
    #[serde(default = "default_adaptive_max_workers")]
    pub adaptive_max_workers: usize,
    #[serde(default = "default_max_retries")]
    pub max_retries: u32,
    #[serde(default = "default_auto_resume")]
    pub auto_resume: bool,
    pub language: String,
    pub theme: String,
    pub notifications: bool,
    pub verify_sha256: bool,
    #[serde(default = "default_log_level")]
    pub log_level: String,
    #[serde(default = "default_perf_monitoring")]
    pub perf_monitoring: bool,
    #[serde(default = "default_organize_by_channel")]
    pub organize_by_channel: bool,
    #[serde(default = "default_download_photos")]
    pub download_photos: bool,
    #[serde(default = "default_download_albums")]
    pub download_albums: bool,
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
            chunk_size_bytes: default_chunk_size_bytes(),
            worker_mode: default_worker_mode(),
            fixed_workers: default_fixed_workers(),
            adaptive_min_workers: default_adaptive_min_workers(),
            adaptive_max_workers: default_adaptive_max_workers(),
            max_retries: default_max_retries(),
            auto_resume: default_auto_resume(),
            language: "ar".into(),
            theme: "dark".into(),
            notifications: true,
            verify_sha256: true,
            log_level: default_log_level(),
            perf_monitoring: default_perf_monitoring(),
            organize_by_channel: default_organize_by_channel(),
            download_photos: default_download_photos(),
            download_albums: default_download_albums(),
        }
    }
}

impl AppSettings {
    /// Returns a safely bounded copy of persisted settings so legacy or manually edited
    /// SQLite JSON rows never inject invalid runtime values into the download engine.
    pub fn sanitized(&self) -> Self {
        let def = Self::default();
        let trimmed_dir = self.download_dir.trim();
        let safe_dir = if trimmed_dir.is_empty()
            || trimmed_dir.contains('\0')
            || Path::new(trimmed_dir)
                .components()
                .any(|c| matches!(c, std::path::Component::ParentDir))
        {
            def.download_dir
        } else {
            trimmed_dir.to_string()
        };
        let adaptive_max = self.adaptive_max_workers.clamp(1, 32);
        let adaptive_min = self.adaptive_min_workers.clamp(1, adaptive_max);
        Self {
            download_dir: safe_dir,
            max_concurrent: self.max_concurrent.clamp(1, 8),
            global_workers: self.global_workers.clamp(1, 32),
            chunk_size_bytes: if turbo_engine::chunk::is_supported_chunk_size(self.chunk_size_bytes)
            {
                self.chunk_size_bytes
            } else {
                CHUNK_SIZE_512K
            },
            worker_mode: if self.worker_mode == "fixed" {
                "fixed".into()
            } else {
                "adaptive".into()
            },
            fixed_workers: self.fixed_workers.clamp(1, 32),
            adaptive_min_workers: adaptive_min,
            adaptive_max_workers: adaptive_max,
            max_retries: self.max_retries.min(20),
            auto_resume: self.auto_resume,
            language: if self.language == "en" {
                "en".into()
            } else {
                "ar".into()
            },
            theme: if self.theme == "light" {
                "light".into()
            } else {
                "dark".into()
            },
            notifications: self.notifications,
            verify_sha256: self.verify_sha256,
            log_level: match self.log_level.as_str() {
                "error" | "warn" | "info" | "debug" => self.log_level.clone(),
                _ => "info".into(),
            },
            perf_monitoring: self.perf_monitoring,
            organize_by_channel: self.organize_by_channel,
            download_photos: self.download_photos,
            download_albums: self.download_albums,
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
    #[serde(default = "default_chunk_size_bytes")]
    pub chunk_size: u64,
    pub state: String,
    #[serde(default)]
    pub peer_hex: Option<String>,
    #[serde(default)]
    pub media_id: Option<i64>,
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

/// Non-secret account profile metadata stored in SQLite (NEVER stores `api_hash` or session bytes).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AccountMeta {
    pub api_id: i32,
    pub account_id: i64,
    pub first_name: String,
    pub username: Option<String>,
    pub phone: Option<String>,
    pub session_version: i32,
    pub last_restored_at: i64,
}

pub struct AppDb {
    conn: Mutex<Connection>,
}

fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

impl AppDb {
    pub fn open(path: &Path) -> Result<Self, String> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }

        let existed_before = path.exists()
            && std::fs::metadata(path)
                .map(|m| m.len() > 0)
                .unwrap_or(false);

        let mut conn = Connection::open(path).map_err(|e| e.to_string())?;
        conn.execute_batch("PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL;")
            .map_err(|e| e.to_string())?;

        let current_version: i32 = conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .map_err(|e| format!("Failed reading SQLite user_version: {e}"))?;

        if current_version > CURRENT_SCHEMA_VERSION {
            return Err(format!(
                "Database schema version {current_version} is newer than supported version {CURRENT_SCHEMA_VERSION}"
            ));
        }

        // Before migrating an existing V10/V11 database to V12, create a safe backup copy.
        if existed_before && current_version < CURRENT_SCHEMA_VERSION {
            let mut bak_os = path.as_os_str().to_os_string();
            bak_os.push(".pre-v12.bak");
            let bak_path = PathBuf::from(bak_os);
            if !bak_path.exists() {
                let _ = conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");
                let _ = std::fs::copy(path, &bak_path);
            }
        }

        Self::run_migrations(&mut conn, current_version)?;

        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    fn run_migrations(conn: &mut Connection, from_version: i32) -> Result<(), String> {
        // Ensure base V10/V11 tables exist in all cases (fresh DB or upgrading DB).
        let tx = conn
            .transaction()
            .map_err(|e| format!("Failed starting migration transaction: {e}"))?;

        tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS schema_migrations (
                 version INTEGER PRIMARY KEY,
                 applied_at INTEGER NOT NULL,
                 description TEXT NOT NULL
             );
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
                 chunk_size INTEGER NOT NULL DEFAULT 524288,
                 state TEXT NOT NULL,
                 peer_hex TEXT,
                 media_id INTEGER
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
        .map_err(|e| format!("Base schema creation failed: {e}"))?;

        // Migration v1: Ensure `tasks.chunk_size` exists (for V10 -> V11/V12 upgrades).
        if from_version < 1 {
            let has_chunk_size = {
                let mut stmt = tx
                    .prepare("PRAGMA table_info(tasks)")
                    .map_err(|e| e.to_string())?;
                let cols = stmt
                    .query_map([], |r| r.get::<_, String>(1))
                    .map_err(|e| e.to_string())?
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(|e| e.to_string())?;
                cols.iter().any(|c| c == "chunk_size")
            };
            if !has_chunk_size {
                tx.execute(
                    "ALTER TABLE tasks ADD COLUMN chunk_size INTEGER NOT NULL DEFAULT 524288",
                    [],
                )
                .map_err(|e| format!("Failed migrating tasks.chunk_size column: {e}"))?;
            }
            tx.execute(
                "INSERT OR IGNORE INTO schema_migrations (version, applied_at, description)
                 VALUES (1, ?1, 'V11 tasks.chunk_size & settings compatibility')",
                params![now_unix()],
            )
            .map_err(|e| format!("Failed recording migration v1: {e}"))?;
        }

        // Migration v2 (V12): Non-secret `account_meta` table for session diagnostics & continuity.
        if from_version < 2 {
            tx.execute_batch(
                "CREATE TABLE IF NOT EXISTS account_meta (
                     id INTEGER PRIMARY KEY CHECK (id = 1),
                     api_id INTEGER NOT NULL,
                     account_id INTEGER NOT NULL,
                     first_name TEXT NOT NULL,
                     username TEXT,
                     phone TEXT,
                     session_version INTEGER NOT NULL DEFAULT 1,
                     last_restored_at INTEGER NOT NULL
                 );",
            )
            .map_err(|e| format!("Failed creating V12 account_meta table: {e}"))?;
            tx.execute(
                "INSERT OR IGNORE INTO schema_migrations (version, applied_at, description)
                 VALUES (2, ?1, 'V12 account_meta & transactional migration ledger')",
                params![now_unix()],
            )
            .map_err(|e| format!("Failed recording migration v2: {e}"))?;
        }

        // Migration v3 (V12 Long-Term Resume): Persist `peer_hex` (PackedChat access_hash) and
        // `media_id` (Telegram document/photo ID) so multi-day offline resume never loses peer
        // resolution for unjoined public channels or deep dialogs and verifies remote identity.
        if from_version < 3 {
            let cols = {
                let mut stmt = tx
                    .prepare("PRAGMA table_info(tasks)")
                    .map_err(|e| e.to_string())?;
                let rows = stmt
                    .query_map([], |r| r.get::<_, String>(1))
                    .map_err(|e| e.to_string())?;
                rows.collect::<Result<Vec<_>, _>>()
                    .map_err(|e| e.to_string())?
            };
            if !cols.iter().any(|c| c == "peer_hex") {
                tx.execute("ALTER TABLE tasks ADD COLUMN peer_hex TEXT", [])
                    .map_err(|e| format!("Failed migrating tasks.peer_hex column: {e}"))?;
            }
            if !cols.iter().any(|c| c == "media_id") {
                tx.execute("ALTER TABLE tasks ADD COLUMN media_id INTEGER", [])
                    .map_err(|e| format!("Failed migrating tasks.media_id column: {e}"))?;
            }
            tx.execute(
                "INSERT OR IGNORE INTO schema_migrations (version, applied_at, description)
                 VALUES (3, ?1, 'V12 tasks.peer_hex and tasks.media_id for long-term resume')",
                params![now_unix()],
            )
            .map_err(|e| format!("Failed recording migration v3: {e}"))?;
        }

        tx.execute_batch(&format!("PRAGMA user_version = {CURRENT_SCHEMA_VERSION};"))
            .map_err(|e| format!("Failed setting PRAGMA user_version: {e}"))?;

        tx.commit()
            .map_err(|e| format!("Failed committing SQLite migration transaction: {e}"))?;
        Ok(())
    }

    /// Flushes and truncates the SQLite WAL file into the main database file on clean shutdown.
    pub fn checkpoint_wal(&self) -> Result<(), String> {
        let conn = self.conn.lock().unwrap();
        conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")
            .map_err(|e| format!("Failed checkpointing SQLite WAL: {e}"))
    }

    pub fn schema_version(&self) -> Result<i32, String> {
        let conn = self.conn.lock().unwrap();
        conn.query_row("PRAGMA user_version", [], |r| r.get(0))
            .map_err(|e| format!("Failed reading schema version: {e}"))
    }

    /// Returns `Ok(Default)` ONLY when no settings row exists yet; surfaces DB or JSON errors explicitly (V3-MED-04).
    pub fn load_settings(&self) -> Result<AppSettings, String> {
        let conn = self.conn.lock().unwrap();
        match conn.query_row("SELECT json FROM settings WHERE id = 1", [], |r| {
            r.get::<_, String>(0)
        }) {
            Ok(json) => serde_json::from_str::<AppSettings>(&json)
                .map(|s| s.sanitized())
                .map_err(|e| format!("Corrupt settings JSON in SQLite: {e}")),
            Err(rusqlite::Error::QueryReturnedNoRows) => Ok(AppSettings::default()),
            Err(e) => Err(format!("Failed reading settings from SQLite: {e}")),
        }
    }

    pub fn save_settings(&self, s: &AppSettings) -> Result<(), String> {
        let json = serde_json::to_string(s).map_err(|e| e.to_string())?;
        let mut conn = self.conn.lock().unwrap();
        let tx = conn
            .transaction()
            .map_err(|e| format!("Failed starting settings transaction: {e}"))?;
        tx.execute(
            "INSERT INTO settings (id, json) VALUES (1, ?1)
             ON CONFLICT(id) DO UPDATE SET json = excluded.json",
            params![json],
        )
        .map_err(|e| format!("Failed persisting settings to SQLite: {e}"))?;
        tx.commit()
            .map_err(|e| format!("Failed committing settings transaction: {e}"))?;
        Ok(())
    }

    pub fn save_account_meta(&self, meta: &AccountMeta) -> Result<(), String> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO account_meta
             (id, api_id, account_id, first_name, username, phone, session_version, last_restored_at)
             VALUES (1, ?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(id) DO UPDATE SET
               api_id = excluded.api_id,
               account_id = excluded.account_id,
               first_name = excluded.first_name,
               username = excluded.username,
               phone = excluded.phone,
               session_version = excluded.session_version,
               last_restored_at = excluded.last_restored_at",
            params![
                meta.api_id,
                meta.account_id,
                meta.first_name,
                meta.username,
                meta.phone,
                meta.session_version,
                meta.last_restored_at
            ],
        )
        .map_err(|e| format!("Failed saving account metadata: {e}"))?;
        Ok(())
    }

    pub fn load_account_meta(&self) -> Result<Option<AccountMeta>, String> {
        let conn = self.conn.lock().unwrap();
        match conn.query_row(
            "SELECT api_id, account_id, first_name, username, phone, session_version, last_restored_at
             FROM account_meta WHERE id = 1",
            [],
            |r| {
                Ok(AccountMeta {
                    api_id: r.get(0)?,
                    account_id: r.get(1)?,
                    first_name: r.get(2)?,
                    username: r.get(3)?,
                    phone: r.get(4)?,
                    session_version: r.get(5)?,
                    last_restored_at: r.get(6)?,
                })
            },
        ) {
            Ok(m) => Ok(Some(m)),
            Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
            Err(e) => Err(format!("Failed loading account metadata: {e}")),
        }
    }

    pub fn clear_account_meta(&self) -> Result<(), String> {
        let conn = self.conn.lock().unwrap();
        conn.execute("DELETE FROM account_meta", [])
            .map_err(|e| format!("Failed clearing account metadata: {e}"))?;
        Ok(())
    }

    /// Explicit opt-in nuclear reset of user data tables (NEVER called on normal shutdown or upgrades).
    pub fn clear_all_user_data(&self) -> Result<(), String> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn
            .transaction()
            .map_err(|e| format!("Failed starting reset transaction: {e}"))?;
        tx.execute("DELETE FROM tasks", [])
            .map_err(|e| format!("Failed clearing tasks: {e}"))?;
        tx.execute("DELETE FROM history", [])
            .map_err(|e| format!("Failed clearing history: {e}"))?;
        tx.execute("DELETE FROM account_meta", [])
            .map_err(|e| format!("Failed clearing account_meta: {e}"))?;
        tx.execute("DELETE FROM settings", [])
            .map_err(|e| format!("Failed clearing settings: {e}"))?;
        tx.commit()
            .map_err(|e| format!("Failed committing reset transaction: {e}"))?;
        Ok(())
    }

    pub fn upsert_task(&self, t: &PersistedTask) -> Result<(), String> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT OR REPLACE INTO tasks (id, chat_id, message_id, filename, dest_path, size_bytes, chunk_size, state, peer_hex, media_id)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                t.id,
                t.chat_id,
                t.message_id,
                t.filename,
                t.dest_path,
                t.size_bytes as i64,
                t.chunk_size as i64,
                t.state,
                t.peer_hex,
                t.media_id
            ],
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
                "SELECT id, chat_id, message_id, filename, dest_path, size_bytes, chunk_size, state, peer_hex, media_id FROM tasks",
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
                    chunk_size: r
                        .get::<_, i64>(6)
                        .ok()
                        .filter(|&v| v > 0)
                        .map(|v| v as u64)
                        .unwrap_or(CHUNK_SIZE_512K),
                    state: r.get(7)?,
                    peer_hex: r.get(8)?,
                    media_id: r.get(9)?,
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

    pub fn clear_history(&self) -> Result<usize, String> {
        let conn = self.conn.lock().unwrap();
        conn.execute("DELETE FROM history", [])
            .map_err(|e| format!("Failed clearing history: {e}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migrates_v10_and_v11_sqlite_databases_preserving_settings_tasks_and_history() {
        let tmp =
            std::env::temp_dir().join(format!("turbo_v12_db_mig_{}.sqlite3", std::process::id()));
        let _ = std::fs::remove_file(&tmp);
        let bak = PathBuf::from(format!("{}.pre-v12.bak", tmp.display()));
        let _ = std::fs::remove_file(&bak);

        // Create authentic V10/V11 fixture (user_version = 0, old settings JSON without V12 fields).
        {
            let conn = Connection::open(&tmp).unwrap();
            conn.execute_batch(
                "CREATE TABLE settings (id INTEGER PRIMARY KEY CHECK (id = 1), json TEXT NOT NULL);
                 CREATE TABLE tasks (
                     id TEXT PRIMARY KEY,
                     chat_id INTEGER NOT NULL,
                     message_id INTEGER NOT NULL,
                     filename TEXT NOT NULL,
                     dest_path TEXT NOT NULL,
                     size_bytes INTEGER NOT NULL,
                     state TEXT NOT NULL
                 );
                 CREATE TABLE history (
                     id TEXT PRIMARY KEY,
                     filename TEXT NOT NULL,
                     dest_path TEXT NOT NULL,
                     size_bytes INTEGER NOT NULL,
                     sha256 TEXT,
                     avg_speed_bps REAL NOT NULL,
                     completed_at INTEGER NOT NULL
                 );",
            )
            .unwrap();
            conn.execute(
                "INSERT INTO settings (id, json) VALUES (1, ?1)",
                params![r#"{"download_dir":"C:\\Downloads","max_concurrent":4,"global_workers":12,"language":"ar","theme":"dark","notifications":true,"verify_sha256":true}"#],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO tasks (id, chat_id, message_id, filename, dest_path, size_bytes, state)
                 VALUES ('t1', 100, 5, 'archive.zip', 'C:\\Downloads\\archive.zip', 1048576, 'paused')",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO history (id, filename, dest_path, size_bytes, sha256, avg_speed_bps, completed_at)
                 VALUES ('h1', 'movie.mkv', 'C:\\Downloads\\movie.mkv', 2097152, 'abcd', 5000000.0, 1700000000)",
                [],
            )
            .unwrap();
        }

        // Open with V12 AppDb -> triggers automatic backup + transactional migration.
        let db = AppDb::open(&tmp).unwrap();
        assert_eq!(db.schema_version().unwrap(), CURRENT_SCHEMA_VERSION);
        assert!(bak.exists(), "Pre-migration backup must be created");

        let settings = db.load_settings().unwrap();
        assert_eq!(settings.download_dir, "C:\\Downloads");
        assert_eq!(settings.max_concurrent, 4);
        assert!(!settings.organize_by_channel);
        assert!(settings.download_photos);
        assert!(settings.download_albums);

        let tasks = db.list_pending_tasks().unwrap();
        assert_eq!(tasks.len(), 1);
        assert_eq!(tasks[0].chunk_size, CHUNK_SIZE_512K);

        let history = db.list_history(10).unwrap();
        assert_eq!(history.len(), 1);
        assert_eq!(history[0].filename, "movie.mkv");

        // Save and read non-secret account metadata.
        db.save_account_meta(&AccountMeta {
            api_id: 12345,
            account_id: 999,
            first_name: "Test".into(),
            username: Some("tester".into()),
            phone: None,
            session_version: 1,
            last_restored_at: 1700000100,
        })
        .unwrap();
        let meta = db.load_account_meta().unwrap().unwrap();
        assert_eq!(meta.api_id, 12345);
        assert_eq!(meta.account_id, 999);
        assert_eq!(tasks[0].peer_hex, None);
        assert_eq!(tasks[0].media_id, None);

        // Verify v3 peer_hex + media_id persistence across WAL checkpoint and reopen.
        db.upsert_task(&PersistedTask {
            id: "t50gb".into(),
            chat_id: 1_999_888_777,
            message_id: 42,
            filename: "dataset_50gb.tar".into(),
            dest_path: "C:\\Downloads\\dataset_50gb.tar".into(),
            size_bytes: 50 * 1024 * 1024 * 1024,
            chunk_size: CHUNK_SIZE_512K,
            state: "queued".into(),
            peer_hex: Some("0123456789abcdef0123456789abcdef01".into()),
            media_id: Some(777_888_999),
        })
        .unwrap();
        db.checkpoint_wal().unwrap();
        drop(db);

        let reopened = AppDb::open(&tmp).unwrap();
        let all = reopened.list_pending_tasks().unwrap();
        let big = all.iter().find(|t| t.id == "t50gb").unwrap();
        assert_eq!(big.size_bytes, 50 * 1024 * 1024 * 1024);
        assert_eq!(
            big.peer_hex.as_deref(),
            Some("0123456789abcdef0123456789abcdef01")
        );
        assert_eq!(big.media_id, Some(777_888_999));

        let _ = std::fs::remove_file(&tmp);
        let _ = std::fs::remove_file(&bak);
    }

    #[test]
    fn restore_policy_enforces_auto_resume_rules_for_all_task_states() {
        assert_eq!(
            classify_restored_task_action("queued", true),
            RestorePolicyAction::RestoreQueued
        );
        assert_eq!(
            classify_restored_task_action("running", true),
            RestorePolicyAction::RestoreQueued
        );
        assert_eq!(
            classify_restored_task_action("queued", false),
            RestorePolicyAction::RestorePaused
        );
        assert_eq!(
            classify_restored_task_action("paused", true),
            RestorePolicyAction::RestorePaused
        );
        assert_eq!(
            classify_restored_task_action("paused", false),
            RestorePolicyAction::RestorePaused
        );
        assert_eq!(
            classify_restored_task_action("failed", true),
            RestorePolicyAction::RestorePaused
        );
        assert_eq!(
            classify_restored_task_action("cancelled", true),
            RestorePolicyAction::SkipAndCleanup
        );
        assert_eq!(
            classify_restored_task_action("completed", true),
            RestorePolicyAction::SkipAndCleanup
        );
    }

    #[test]
    fn settings_all_19_fields_persist_across_reopen_and_wal_checkpoint() {
        let tmp = std::env::temp_dir().join(format!(
            "turbo_v12_settings_roundtrip_{}.sqlite3",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&tmp);

        let custom = AppSettings {
            download_dir: "D:\\TelegramArchive\\Media".into(),
            max_concurrent: 6,
            global_workers: 24,
            chunk_size_bytes: turbo_engine::chunk::CHUNK_SIZE_1M,
            worker_mode: "fixed".into(),
            fixed_workers: 8,
            adaptive_min_workers: 3,
            adaptive_max_workers: 16,
            max_retries: 11,
            auto_resume: false,
            language: "en".into(),
            theme: "light".into(),
            notifications: false,
            verify_sha256: false,
            log_level: "debug".into(),
            perf_monitoring: false,
            organize_by_channel: true,
            download_photos: false,
            download_albums: false,
        };

        {
            let db = AppDb::open(&tmp).unwrap();
            db.save_settings(&custom).unwrap();
            db.checkpoint_wal().unwrap();
        }

        let reopened = AppDb::open(&tmp).unwrap();
        let loaded = reopened.load_settings().unwrap();
        assert_eq!(loaded.download_dir, custom.download_dir);
        assert_eq!(loaded.max_concurrent, custom.max_concurrent);
        assert_eq!(loaded.global_workers, custom.global_workers);
        assert_eq!(loaded.chunk_size_bytes, custom.chunk_size_bytes);
        assert_eq!(loaded.worker_mode, custom.worker_mode);
        assert_eq!(loaded.fixed_workers, custom.fixed_workers);
        assert_eq!(loaded.adaptive_min_workers, custom.adaptive_min_workers);
        assert_eq!(loaded.adaptive_max_workers, custom.adaptive_max_workers);
        assert_eq!(loaded.max_retries, custom.max_retries);
        assert_eq!(loaded.auto_resume, custom.auto_resume);
        assert_eq!(loaded.language, custom.language);
        assert_eq!(loaded.theme, custom.theme);
        assert_eq!(loaded.notifications, custom.notifications);
        assert_eq!(loaded.verify_sha256, custom.verify_sha256);
        assert_eq!(loaded.log_level, custom.log_level);
        assert_eq!(loaded.perf_monitoring, custom.perf_monitoring);
        assert_eq!(loaded.organize_by_channel, custom.organize_by_channel);
        assert_eq!(loaded.download_photos, custom.download_photos);
        assert_eq!(loaded.download_albums, custom.download_albums);

        let _ = std::fs::remove_file(&tmp);
    }

    #[test]
    fn corrupt_settings_json_returns_explicit_error_instead_of_silent_default() {
        let tmp = std::env::temp_dir().join(format!(
            "turbo_v12_settings_corrupt_{}.sqlite3",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&tmp);
        let db = AppDb::open(&tmp).unwrap();
        {
            let conn = db.conn.lock().unwrap();
            conn.execute(
                "INSERT INTO settings (id, json) VALUES (1, '{not-valid-json')",
                [],
            )
            .unwrap();
        }
        let err = db.load_settings().unwrap_err();
        assert!(err.contains("Corrupt settings JSON"));
        let _ = std::fs::remove_file(&tmp);
    }
}
