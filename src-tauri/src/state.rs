use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::Serialize;
use turbo_engine::chunk::{is_supported_chunk_size, ChunkPlan, CHUNK_SIZE_512K};
use turbo_engine::links::build_download_destination;
use turbo_engine::manifest::{manifest_path, part_path, Manifest, ManifestLoad};
use turbo_engine::queue::{DownloadQueue, JobStatus, QueueConfig};
use turbo_engine::sanitize::{safe_join, sanitize_filename};
use turbo_engine::telegram::TelegramSessionManager;
use turbo_engine::{Engine, EngineConfig, Progress, RunState};

use crate::db::{AppDb, AppSettings, HistoryRecord};

#[derive(Debug, Clone, Serialize)]
pub struct JobView {
    pub id: String,
    pub chat_id: i64,
    pub message_id: i32,
    pub filename: String,
    pub dest_path: String,
    pub size_bytes: u64,
    pub chunk_size: u64,
    pub worker_grant: usize,
    pub status: JobStatus,
    pub progress: Option<Progress>,
}

#[derive(Debug, Clone, Serialize)]
pub struct UploadProgressView {
    pub active: bool,
    pub done_bytes: u64,
    pub total_bytes: u64,
    pub file_index: usize,
    pub total_files: usize,
    pub current_file: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct EngineSnapshot {
    pub jobs: Vec<JobView>,
    pub history: Vec<HistoryRecord>,
    pub settings: AppSettings,
    pub total_speed_bps: f64,
    pub active_jobs: usize,
    pub queued_jobs: usize,
    pub active_workers: usize,
    pub global_workers_budget: usize,
    pub total_downloaded_bytes: u64,
    pub total_requests: u64,
    pub total_retries: u64,
    pub total_failures: u64,
    pub avg_latency_ms: f64,
    pub dialog_flood_wait_secs: Option<u64>,
    pub peak_running: usize,
    pub upload_progress: Option<UploadProgressView>,
    pub logs: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct JobMeta {
    pub chat_id: i64,
    pub message_id: i32,
    pub filename: String,
    pub dest_path: String,
    pub size_bytes: u64,
    pub chunk_size: u64,
}

/// Builds a validated `EngineConfig` from persisted `AppSettings` so both startup
/// initialization and live `update_settings` apply identical chunk/worker/retry rules.
pub fn build_engine_config(settings: &AppSettings) -> EngineConfig {
    let chunk_size = if is_supported_chunk_size(settings.chunk_size_bytes) {
        settings.chunk_size_bytes
    } else {
        CHUNK_SIZE_512K
    };
    let global = settings.global_workers.clamp(1, 32);
    let max_retries = settings.max_retries.min(20);

    if settings.worker_mode == "fixed" {
        let fixed = settings.fixed_workers.clamp(1, global);
        EngineConfig {
            chunk_size,
            adaptive: false,
            min_workers: 1,
            start_workers: fixed,
            max_workers: fixed,
            max_retries,
            per_job_worker_cap: Some(fixed),
            ..EngineConfig::default()
        }
    } else {
        let amax = settings.adaptive_max_workers.clamp(1, global);
        let amin = settings.adaptive_min_workers.clamp(1, amax);
        let start = 2usize.clamp(amin, amax);
        EngineConfig {
            chunk_size,
            adaptive: true,
            min_workers: amin,
            start_workers: start,
            max_workers: amax,
            max_retries,
            per_job_worker_cap: Some(amax),
            ..EngineConfig::default()
        }
    }
}

fn log_level_rank(level: &str) -> u8 {
    match level.to_ascii_lowercase().as_str() {
        "error" => 0,
        "warn" => 1,
        "info" => 2,
        "debug" => 3,
        _ => 2,
    }
}

fn line_severity_rank(line: &str) -> u8 {
    let trimmed = line.trim_start();
    if trimmed.starts_with("ERROR") {
        0
    } else if trimmed.starts_with("WARN") {
        1
    } else if trimmed.starts_with("DEBUG") {
        3
    } else {
        2
    }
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

/// Validates a persisted task's destination path from SQLite on restart.
/// Strictly blocks parent-dir traversal (`..`) and NUL bytes while allowing previously
/// created downloads to resume in-place even after the user changes `download_dir`.
pub fn validate_persisted_task_path(base_dir: &Path, candidate: &Path) -> Result<PathBuf, String> {
    if candidate.as_os_str().is_empty()
        || candidate.to_string_lossy().contains('\0')
        || candidate
            .components()
            .any(|c| matches!(c, Component::ParentDir))
    {
        return Err("Restored path contains unsafe traversal or NUL component".into());
    }
    if let Ok(inside) = validate_restored_path(base_dir, candidate) {
        return Ok(inside);
    }
    if !candidate.is_absolute() || candidate.file_name().is_none() {
        return Err(format!(
            "Restored path '{}' is outside configured download_dir '{}' and not an absolute file path",
            candidate.display(),
            base_dir.display()
        ));
    }
    let has_existing_parent = candidate.parent().is_some_and(|p| p.exists());
    let has_existing_resume_artifact =
        part_path(candidate).exists() || manifest_path(candidate).exists();
    if has_existing_parent || has_existing_resume_artifact {
        Ok(candidate.to_path_buf())
    } else {
        Err(format!(
            "Restored path '{}' is outside configured download_dir '{}' and its directory no longer exists",
            candidate.display(),
            base_dir.display()
        ))
    }
}

pub struct AppState {
    pub app_data_dir: PathBuf,
    pub db: Arc<AppDb>,
    pub tg: Arc<TelegramSessionManager>,
    pub queue: Arc<DownloadQueue>,
    pub meta: Arc<Mutex<HashMap<String, JobMeta>>>,
    pub reserved_paths: Arc<Mutex<HashSet<String>>>,
    /// Tracks active completion monitors so resumed/restored jobs always have exactly one watcher (V3-HIGH-01 fixed).
    pub monitored_jobs: Arc<Mutex<HashSet<String>>>,
    /// Set during clean application shutdown so pausing active writers flushes `.part` + `.manifest`
    /// WITHOUT overwriting persisted SQLite `state = "queued"` to `"paused"`.
    pub shutting_down: Arc<AtomicBool>,
    pub upload_progress: Arc<Mutex<Option<UploadProgressView>>>,
    pub logs: Arc<Mutex<Vec<String>>>,
    pub log_level: Arc<Mutex<String>>,
}

impl AppState {
    pub fn initialize(app_data_dir: PathBuf) -> Result<Self, String> {
        let db = Arc::new(AppDb::open(&app_data_dir.join("turbo.sqlite3"))?);
        let mut init_logs = vec![
            "INFO: Turbo Engine V12 initialized (Rust MTProto engine + grammers 0.7 + Versioned DPAPI Vault + SQLite WAL)."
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
        let engine = Engine::new(build_engine_config(&settings));
        let queue = Arc::new(DownloadQueue::new(
            engine,
            QueueConfig {
                max_concurrent: settings.max_concurrent.clamp(1, 8),
                global_workers: settings.global_workers.clamp(1, 32),
            },
        ));
        Ok(Self {
            app_data_dir,
            db,
            tg,
            queue,
            meta: Arc::new(Mutex::new(HashMap::new())),
            reserved_paths: Arc::new(Mutex::new(HashSet::new())),
            monitored_jobs: Arc::new(Mutex::new(HashSet::new())),
            shutting_down: Arc::new(AtomicBool::new(false)),
            upload_progress: Arc::new(Mutex::new(None)),
            logs: Arc::new(Mutex::new(init_logs)),
            log_level: Arc::new(Mutex::new(settings.log_level)),
        })
    }

    /// Graceful shutdown sequence (V12 Long-Term Resume):
    /// 1. Mark `shutting_down = true` so `spawn_job_monitor` preserves `state = "queued"` in SQLite.
    /// 2. Pause all running/queued jobs so `writer_loop` flushes buffered chunks, syncs `.part`,
    ///    and atomically commits `.manifest` + `.manifest.bak` before exit.
    /// 3. Wait up to 4 seconds for active writers to finish cleanly.
    /// 4. Persist and disconnect Telegram session WITHOUT calling `sign_out()`.
    /// 5. Checkpoint SQLite WAL (`PRAGMA wal_checkpoint(TRUNCATE)`).
    pub async fn shutdown_gracefully(&self) {
        self.shutting_down.store(true, Ordering::SeqCst);
        let active_ids: Vec<String> = self
            .queue
            .list_ids()
            .into_iter()
            .filter(|id| {
                matches!(
                    self.queue.status(id),
                    Some(JobStatus::Running | JobStatus::Queued)
                )
            })
            .collect();
        for id in &active_ids {
            self.queue.pause(id);
        }
        let deadline = Instant::now() + Duration::from_secs(4);
        for id in &active_ids {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break;
            }
            let _ = tokio::time::timeout(remaining, self.queue.wait(id)).await;
        }
        self.tg.shutdown_disconnect().await;
        let _ = self.db.checkpoint_wal();
    }

    /// Single source of truth applying persisted or reset settings to live runtime components:
    /// log filter, per-job worker/retry/chunk engine template, and global worker/concurrency gate.
    pub fn apply_runtime_settings(&self, settings: &AppSettings) {
        let clean = settings.sanitized();
        self.set_log_level(&clean.log_level);
        self.queue.update_engine_config(build_engine_config(&clean));
        self.queue.reconfigure(QueueConfig {
            max_concurrent: clean.max_concurrent,
            global_workers: clean.global_workers,
        });
    }

    pub fn set_log_level(&self, level: &str) {
        *self.log_level.lock().unwrap() = level.to_string();
    }

    pub fn push_log(&self, line: &str) {
        Self::push_log_filtered(&self.logs, &self.log_level, line);
    }

    pub fn push_log_filtered(
        logs_lock: &Arc<Mutex<Vec<String>>>,
        level_lock: &Arc<Mutex<String>>,
        line: &str,
    ) {
        let max_rank = log_level_rank(&level_lock.lock().unwrap());
        if line_severity_rank(line) > max_rank {
            return;
        }
        Self::push_log_arc(logs_lock, line);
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

    /// Atomically chooses and reserves a collision-free destination path, optionally organized
    /// into `<base_dir>/<channel>/<YYYY-MM>/<filename>` when `organize_by_channel` is enabled.
    pub fn reserve_organized_destination(
        &self,
        base_dir: &Path,
        channel_title: Option<&str>,
        date_unix: i64,
        raw_name: &str,
        organize_by_channel: bool,
    ) -> Result<PathBuf, String> {
        let target = if organize_by_channel {
            let organized =
                build_download_destination(base_dir, channel_title, date_unix, raw_name, true);
            validate_restored_path(base_dir, &organized)?
        } else {
            let clean = sanitize_filename(raw_name);
            safe_join(base_dir, Path::new(&clean))
                .ok_or_else(|| "Rejected unsafe destination path".to_string())?
        };

        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("Cannot create destination directory: {e}"))?;
        }

        let mut guard = self.reserved_paths.lock().unwrap();
        let is_free = |p: &Path, set: &HashSet<String>| {
            !set.contains(&reservation_key(p))
                && !p.exists()
                && !part_path(p).exists()
                && !manifest_path(p).exists()
        };
        if is_free(&target, &guard) {
            guard.insert(reservation_key(&target));
            return Ok(target);
        }
        let stem = target
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "file".into());
        let ext = target
            .extension()
            .map(|s| format!(".{}", s.to_string_lossy()))
            .unwrap_or_default();
        let parent = target.parent().map(Path::to_path_buf).unwrap_or_default();
        for n in 2..100_000 {
            let cand = parent.join(format!("{stem} ({n}){ext}"));
            if is_free(&cand, &guard) {
                guard.insert(reservation_key(&cand));
                return Ok(cand);
            }
        }
        Err("Unable to allocate unique download filename after 100,000 attempts".into())
    }

    pub async fn snapshot(&self) -> EngineSnapshot {
        let settings = match self.db.load_settings() {
            Ok(s) => s,
            Err(e) => {
                self.push_log(&format!("ERROR loading settings: {e}"));
                AppSettings::default()
            }
        };
        let history = match self.db.list_history(200) {
            Ok(h) => h,
            Err(e) => {
                self.push_log(&format!("ERROR loading history: {e}"));
                Vec::new()
            }
        };
        let dialog_flood_wait_secs = self.tg.dialog_flood_wait_remaining().await;
        let upload_progress = self.upload_progress.lock().unwrap().clone();

        let meta = self.meta.lock().unwrap();
        let mut jobs = Vec::new();
        let mut total_speed = 0.0;
        let mut active = 0usize;
        let mut queued = 0usize;
        let mut active_workers = 0usize;
        let mut total_requests = 0u64;
        let mut total_retries = 0u64;
        let mut total_failures = 0u64;
        let mut latency_weighted_sum = 0.0f64;
        let mut latency_weight = 0u64;
        let mut in_flight_done_bytes = 0u64;

        for id in self.queue.list_ids() {
            let status = self.queue.status(&id).unwrap_or(JobStatus::Queued);
            let mut progress = self.queue.progress(&id);
            let worker_grant = self.queue.worker_grant(&id).unwrap_or(0);
            if progress.is_none() && matches!(status, JobStatus::Paused | JobStatus::Failed { .. })
            {
                if let Some(m) = meta.get(&id) {
                    progress = Self::load_persisted_progress(m);
                }
            }
            if matches!(status, JobStatus::Running) {
                active += 1;
                if let Some(ref p) = progress {
                    total_speed += p.instant_bps;
                    active_workers += p.workers_active;
                }
            } else if matches!(status, JobStatus::Queued) {
                queued += 1;
            }
            if let Some(ref p) = progress {
                total_requests = total_requests.saturating_add(p.requests);
                total_retries = total_retries.saturating_add(p.retries);
                total_failures = total_failures.saturating_add(p.failures);
                if p.requests > 0 && p.avg_latency_ms > 0.0 {
                    latency_weighted_sum += p.avg_latency_ms * p.requests as f64;
                    latency_weight = latency_weight.saturating_add(p.requests);
                }
                if !matches!(status, JobStatus::Completed { .. }) {
                    in_flight_done_bytes = in_flight_done_bytes.saturating_add(p.done_bytes);
                }
            }
            if let Some(m) = meta.get(&id) {
                let chunk_size = self.queue.job_chunk_size(&id).unwrap_or(m.chunk_size);
                jobs.push(JobView {
                    id,
                    chat_id: m.chat_id,
                    message_id: m.message_id,
                    filename: m.filename.clone(),
                    dest_path: m.dest_path.clone(),
                    size_bytes: m.size_bytes,
                    chunk_size,
                    worker_grant,
                    status,
                    progress,
                });
            }
        }
        let history_bytes: u64 = history.iter().map(|h| h.size_bytes).sum();
        let avg_latency_ms = if latency_weight > 0 {
            latency_weighted_sum / latency_weight as f64
        } else {
            0.0
        };

        EngineSnapshot {
            jobs,
            history,
            settings,
            total_speed_bps: total_speed,
            active_jobs: active,
            queued_jobs: queued,
            active_workers,
            global_workers_budget: self.queue.global_workers_budget(),
            total_downloaded_bytes: history_bytes.saturating_add(in_flight_done_bytes),
            total_requests,
            total_retries,
            total_failures,
            avg_latency_ms,
            dialog_flood_wait_secs,
            peak_running: self.queue.peak_running(),
            upload_progress,
            logs: self.logs.lock().unwrap().clone(),
        }
    }

    /// Reads informational persisted progress from `.manifest` (or `.manifest.bak`) for a restored
    /// paused/failed task before the user clicks Resume. Actual resume always performs full CRC-32
    /// verification of `.part` chunks inside `turbo_engine::engine::Engine`.
    fn load_persisted_progress(meta: &JobMeta) -> Option<Progress> {
        let dest = PathBuf::from(&meta.dest_path);
        let mf_path = manifest_path(&dest);
        let mf = match Manifest::load_recoverable(&mf_path) {
            Ok(ManifestLoad::Valid(m)) | Ok(ManifestLoad::RecoveredFromBackup(m)) => m,
            _ => return None,
        };
        if mf.file_size != meta.size_bytes || mf.chunk_size == 0 {
            return None;
        }
        let plan = ChunkPlan::new(meta.size_bytes, mf.chunk_size).ok()?;
        let done_bytes = mf.recorded_bytes(&plan).min(meta.size_bytes);
        Some(Progress {
            state: Some(RunState::Paused),
            total_bytes: meta.size_bytes,
            done_bytes,
            chunks_total: plan.count(),
            chunks_done: mf.done.len().min(plan.count() as usize) as u32,
            chunk_size: mf.chunk_size,
            ..Progress::default()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn push_log_filtered_strictly_enforces_configured_log_level() {
        let logs = Arc::new(Mutex::new(Vec::new()));
        let level = Arc::new(Mutex::new("error".to_string()));

        AppState::push_log_filtered(&logs, &level, "DEBUG: verbose detail");
        AppState::push_log_filtered(&logs, &level, "INFO: Completed download 'a.bin'.");
        AppState::push_log_filtered(&logs, &level, "WARN: transient timeout");
        AppState::push_log_filtered(&logs, &level, "ERROR: disk full");

        let collected = logs.lock().unwrap().clone();
        assert_eq!(collected.len(), 1);
        assert!(collected[0].starts_with("ERROR:"));
    }

    #[test]
    fn validate_persisted_task_path_preserves_paused_downloads_after_dir_change_and_blocks_traversal()
    {
        let base_old = std::env::temp_dir().join(format!("turbo_old_dir_{}", std::process::id()));
        let base_new = std::env::temp_dir().join(format!("turbo_new_dir_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&base_old);
        let _ = std::fs::create_dir_all(&base_new);

        let old_file = base_old.join("paused_video.mkv");
        assert!(validate_persisted_task_path(&base_new, &old_file).is_ok());

        let traversal = base_new.join("..").join("escape.mkv");
        assert!(validate_persisted_task_path(&base_new, &traversal).is_err());

        let relative_outside = PathBuf::from("other/file.bin");
        assert!(validate_persisted_task_path(&base_new, &relative_outside).is_err());

        let _ = std::fs::remove_dir_all(&base_old);
        let _ = std::fs::remove_dir_all(&base_new);
    }

    #[test]
    fn app_state_initialize_and_apply_runtime_settings_enforce_persisted_values() {
        let app_dir = std::env::temp_dir().join(format!("turbo_state_rt_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&app_dir);

        {
            let state = AppState::initialize(app_dir.clone()).unwrap();
            let custom = AppSettings {
                max_concurrent: 5,
                global_workers: 18,
                worker_mode: "fixed".into(),
                fixed_workers: 6,
                log_level: "warn".into(),
                ..AppSettings::default()
            };
            state.db.save_settings(&custom).unwrap();
            state.apply_runtime_settings(&custom);
            assert_eq!(state.queue.max_concurrent_limit(), 5);
            assert_eq!(state.queue.global_workers_budget(), 18);
            assert_eq!(*state.log_level.lock().unwrap(), "warn");
        }

        // Re-initialize from disk (simulating cold restart) -> runtime must hydrate persisted limits.
        let restarted = AppState::initialize(app_dir.clone()).unwrap();
        assert_eq!(restarted.queue.max_concurrent_limit(), 5);
        assert_eq!(restarted.queue.global_workers_budget(), 18);
        assert_eq!(*restarted.log_level.lock().unwrap(), "warn");

        let _ = std::fs::remove_dir_all(&app_dir);
    }
}
