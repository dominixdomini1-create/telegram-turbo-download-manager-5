use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde::Serialize;
use turbo_engine::manifest::{manifest_path, part_path};
use turbo_engine::queue::{DownloadQueue, JobStatus, QueueConfig};
use turbo_engine::sanitize::{safe_join, sanitize_filename};
use turbo_engine::telegram::TelegramSessionManager;
use turbo_engine::{Engine, EngineConfig, Progress};

use crate::db::{AppDb, AppSettings, HistoryRecord};

#[derive(Debug, Clone, Serialize)]
pub struct JobView {
    pub id: String,
    pub filename: String,
    pub dest_path: String,
    pub size_bytes: u64,
    pub status: JobStatus,
    pub progress: Option<Progress>,
}

#[derive(Debug, Clone, Serialize)]
pub struct EngineSnapshot {
    pub jobs: Vec<JobView>,
    pub history: Vec<HistoryRecord>,
    pub settings: AppSettings,
    pub total_speed_bps: f64,
    pub active_jobs: usize,
    pub peak_running: usize,
    pub logs: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct JobMeta {
    pub filename: String,
    pub dest_path: String,
    pub size_bytes: u64,
}

/// Normalizes a path into a reservation key; case-insensitive on Windows to prevent `file.zip` vs `FILE.zip` collisions (V3-MED-06 fixed).
pub fn reservation_key(p: &Path) -> String {
    let raw = p.to_string_lossy();
    #[cfg(windows)]
    {
        raw.replace('/', "\\").to_lowercase()
    }
    #[cfg(not(windows))]
    {
        raw.into_owned()
    }
}

/// Validates that a restored destination path is strictly inside `base_dir` with no traversal components (V3-MED-05 fixed).
pub fn validate_restored_path(base_dir: &Path, candidate: &Path) -> Result<PathBuf, String> {
    if candidate
        .components()
        .any(|c| matches!(c, Component::ParentDir))
    {
        return Err("Restored path contains parent traversal component".into());
    }
    let rel = candidate.strip_prefix(base_dir).map_err(|_| {
        format!(
            "Restored path '{}' is outside configured download_dir '{}'",
            candidate.display(),
            base_dir.display()
        )
    })?;
    safe_join(base_dir, rel).ok_or_else(|| "Restored path failed safe_join validation".into())
}

pub struct AppState {
    pub db: Arc<AppDb>,
    pub tg: Arc<TelegramSessionManager>,
    pub queue: Arc<DownloadQueue>,
    pub meta: Arc<Mutex<HashMap<String, JobMeta>>>,
    pub reserved_paths: Arc<Mutex<HashSet<String>>>,
    /// Tracks active completion monitors so resumed/restored jobs always have exactly one watcher (V3-HIGH-01 fixed).
    pub monitored_jobs: Arc<Mutex<HashSet<String>>>,
    pub logs: Arc<Mutex<Vec<String>>>,
}

impl AppState {
    pub fn initialize(app_data_dir: PathBuf) -> Result<Self, String> {
        let db = Arc::new(AppDb::open(&app_data_dir.join("turbo.sqlite3"))?);
        let mut init_logs = vec![
            "Turbo Engine initialized (Candidate C Rust core + grammers 0.7 MTProto + DPAPI Vault + SQLite)."
                .into(),
        ];
        let settings = match db.load_settings() {
            Ok(s) => s,
            Err(e) => {
                init_logs.push(format!(
                    "WARN: {e}; falling back to default settings until saved."
                ));
                AppSettings::default()
            }
        };
        let tg = Arc::new(TelegramSessionManager::new(
            app_data_dir.join("telegram_session.dpapi"),
        ));
        let engine = Engine::new(EngineConfig::default());
        let queue = Arc::new(DownloadQueue::new(
            engine,
            QueueConfig {
                max_concurrent: settings.max_concurrent.clamp(1, 8),
                global_workers: settings.global_workers.clamp(1, 32),
            },
        ));
        Ok(Self {
            db,
            tg,
            queue,
            meta: Arc::new(Mutex::new(HashMap::new())),
            reserved_paths: Arc::new(Mutex::new(HashSet::new())),
            monitored_jobs: Arc::new(Mutex::new(HashSet::new())),
            logs: Arc::new(Mutex::new(init_logs)),
        })
    }

    pub fn push_log(&self, line: &str) {
        Self::push_log_arc(&self.logs, line);
    }

    pub fn push_log_arc(logs_lock: &Arc<Mutex<Vec<String>>>, line: &str) {
        let clean = turbo_engine::redact::redact_secrets(line);
        let mut logs = logs_lock.lock().unwrap();
        logs.push(clean);
        if logs.len() > 250 {
            let drain = logs.len() - 250;
            logs.drain(0..drain);
        }
    }

    pub fn reserve_existing_path(&self, p: &Path) -> Result<(), String> {
        let key = reservation_key(p);
        let mut guard = self.reserved_paths.lock().unwrap();
        if guard.contains(&key) {
            return Err(format!(
                "Destination path '{}' is already reserved by another active job",
                p.display()
            ));
        }
        guard.insert(key);
        Ok(())
    }

    pub fn release_path_arc(reserved: &Arc<Mutex<HashSet<String>>>, p: &Path) {
        reserved.lock().unwrap().remove(&reservation_key(p));
    }

    /// Atomically chooses and reserves a collision-free destination path (case-insensitive on Windows, V3-MED-06 fixed).
    pub fn reserve_destination(&self, base_dir: &Path, raw_name: &str) -> Result<PathBuf, String> {
        let clean = sanitize_filename(raw_name);
        let base = safe_join(base_dir, Path::new(&clean))
            .ok_or_else(|| "Rejected unsafe destination path".to_string())?;
        let mut guard = self.reserved_paths.lock().unwrap();
        let is_free = |p: &Path, set: &HashSet<String>| {
            !set.contains(&reservation_key(p))
                && !p.exists()
                && !part_path(p).exists()
                && !manifest_path(p).exists()
        };
        if is_free(&base, &guard) {
            guard.insert(reservation_key(&base));
            return Ok(base);
        }
        let stem = base
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "file".into());
        let ext = base
            .extension()
            .map(|s| format!(".{}", s.to_string_lossy()))
            .unwrap_or_default();
        let parent = base.parent().map(Path::to_path_buf).unwrap_or_default();
        for n in 2..100_000 {
            let cand = parent.join(format!("{stem} ({n}){ext}"));
            if is_free(&cand, &guard) {
                guard.insert(reservation_key(&cand));
                return Ok(cand);
            }
        }
        Err("Unable to allocate unique download filename after 100,000 attempts".into())
    }

    pub fn snapshot(&self) -> EngineSnapshot {
        let settings = match self.db.load_settings() {
            Ok(s) => s,
            Err(e) => {
                self.push_log(&format!("ERROR loading settings: {e}"));
                AppSettings::default()
            }
        };
        let history = match self.db.list_history(100) {
            Ok(h) => h,
            Err(e) => {
                self.push_log(&format!("ERROR loading history: {e}"));
                Vec::new()
            }
        };
        let meta = self.meta.lock().unwrap();
        let mut jobs = Vec::new();
        let mut total_speed = 0.0;
        let mut active = 0usize;
        for id in self.queue.list_ids() {
            let status = self.queue.status(&id).unwrap_or(JobStatus::Queued);
            let progress = self.queue.progress(&id);
            if matches!(status, JobStatus::Running) {
                active += 1;
                if let Some(ref p) = progress {
                    total_speed += p.instant_bps;
                }
            }
            if let Some(m) = meta.get(&id) {
                jobs.push(JobView {
                    id,
                    filename: m.filename.clone(),
                    dest_path: m.dest_path.clone(),
                    size_bytes: m.size_bytes,
                    status,
                    progress,
                });
            }
        }
        EngineSnapshot {
            jobs,
            history,
            settings,
            total_speed_bps: total_speed,
            active_jobs: active,
            peak_running: self.queue.peak_running(),
            logs: self.logs.lock().unwrap().clone(),
        }
    }
}
