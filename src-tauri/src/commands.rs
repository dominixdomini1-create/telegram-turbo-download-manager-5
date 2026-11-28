use std::path::{Component, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use tauri::State;
use turbo_engine::chunk::is_supported_chunk_size;
use turbo_engine::queue::{JobStatus, QueueConfig};
use turbo_engine::telegram::{ChatsResponse, LiveAuthState, MediaPage};
use turbo_engine::JobSpec;
use uuid::Uuid;

use crate::db::{AppSettings, HistoryRecord, PersistedTask};
use crate::state::{
    build_engine_config, validate_restored_path, AppState, EngineSnapshot, JobMeta,
};

#[tauri::command]
pub async fn auth_status(state: State<'_, AppState>) -> Result<LiveAuthState, String> {
    if let Some(warn) = state.tg.take_warning().await {
        state.push_log(&format!("WARN: {warn}"));
    }
    Ok(state.tg.status().await)
}

#[tauri::command]
pub async fn auth_restore(
    state: State<'_, AppState>,
    api_id: i32,
    api_hash: String,
) -> Result<LiveAuthState, String> {
    state.push_log("INFO: Connecting to Telegram MTProto and restoring DPAPI session...");
    let st = state.tg.connect_and_restore(api_id, api_hash).await?;
    if let Some(warn) = state.tg.take_warning().await {
        state.push_log(&format!("WARN: {warn}"));
    }
    Ok(st)
}

#[tauri::command]
pub async fn auth_request_code(
    state: State<'_, AppState>,
    api_id: i32,
    api_hash: String,
    phone: String,
) -> Result<LiveAuthState, String> {
    state.push_log("INFO: Requesting Telegram login code...");
    state.tg.request_login_code(api_id, api_hash, phone).await
}

#[tauri::command]
pub async fn auth_verify_code(
    state: State<'_, AppState>,
    code: String,
) -> Result<LiveAuthState, String> {
    state.push_log("INFO: Verifying login code...");
    state.tg.sign_in_code(&code).await
}

#[tauri::command]
pub async fn auth_verify_2fa(
    state: State<'_, AppState>,
    password: String,
) -> Result<LiveAuthState, String> {
    state.push_log("INFO: Verifying 2FA SRP password...");
    state.tg.verify_2fa_password(&password).await
}

#[tauri::command]
pub async fn auth_logout(state: State<'_, AppState>) -> Result<(), String> {
    state.push_log("INFO: Signing out and wiping DPAPI session vault.");
    state.tg.logout().await
}

#[tauri::command]
pub async fn tg_list_chats(
    state: State<'_, AppState>,
    limit: Option<usize>,
    force_refresh: Option<bool>,
) -> Result<ChatsResponse, String> {
    let force = force_refresh.unwrap_or(false);
    let res = state
        .tg
        .list_chats(limit.unwrap_or(100).min(200), force)
        .await;
    match &res {
        Ok(r) => {
            if let Some(ref w) = r.warning {
                state.push_log(&format!("WARN: {w}"));
            } else {
                state.push_log(&format!(
                    "DEBUG: Loaded {} Telegram chat(s) (from_cache={}).",
                    r.chats.len(),
                    r.from_cache
                ));
            }
        }
        Err(e) => state.push_log(&format!("WARN: tg_list_chats failed: {e}")),
    }
    res
}

#[tauri::command]
pub async fn tg_list_media(
    state: State<'_, AppState>,
    chat_id: i64,
    limit: Option<usize>,
    offset_id: Option<i32>,
) -> Result<MediaPage, String> {
    let res = state
        .tg
        .list_media(chat_id, limit.unwrap_or(50).min(200), offset_id)
        .await;
    match &res {
        Ok(page) => state.push_log(&format!(
            "DEBUG: Loaded {} downloadable item(s) for chat {chat_id} (scanned={}, has_more={}).",
            page.items.len(),
            page.scanned_messages,
            page.has_more
        )),
        Err(e) => state.push_log(&format!("WARN: tg_list_media({chat_id}) failed: {e}")),
    }
    res
}

/// Centralized, idempotent completion monitor.
/// Subscribes to the job's `watch::Receiver<JobStatus>` synchronously BEFORE spawning
/// so removing the map entry later cannot race the monitor (V4-HIGH-04 fixed).
fn spawn_job_monitor(state: &AppState, job_id: String, verify_sha: bool) {
    {
        let mut active = state.monitored_jobs.lock().unwrap();
        if !active.insert(job_id.clone()) {
            return;
        }
    }
    let Some(mut rx) = state.queue.subscribe_status(&job_id) else {
        state.monitored_jobs.lock().unwrap().remove(&job_id);
        return;
    };
    let Some(meta) = state.meta.lock().unwrap().get(&job_id).cloned() else {
        state.monitored_jobs.lock().unwrap().remove(&job_id);
        return;
    };

    let db = state.db.clone();
    let reserved = state.reserved_paths.clone();
    let monitored = state.monitored_jobs.clone();
    let logs = state.logs.clone();
    let dpath = PathBuf::from(&meta.dest_path);

    tokio::spawn(async move {
        let outcome = rx
            .wait_for(|s| !matches!(s, JobStatus::Queued | JobStatus::Running))
            .await
            .ok()
            .map(|s| s.clone());

        match outcome {
            Some(JobStatus::Completed {
                path,
                avg_bps,
                peak_bps: _,
            }) => {
                let sha = if verify_sha {
                    let p = dpath.clone();
                    match tokio::task::spawn_blocking(move || {
                        turbo_engine::hash::sha256_file_hex(&p)
                    })
                    .await
                    {
                        Ok(Ok(hex_hash)) => Some(hex_hash),
                        Ok(Err(e)) => {
                            AppState::push_log_arc(
                                &logs,
                                &format!("ERROR computing SHA-256 for '{}': {e}", meta.filename),
                            );
                            None
                        }
                        Err(e) => {
                            AppState::push_log_arc(
                                &logs,
                                &format!("ERROR joining SHA-256 task for '{}': {e}", meta.filename),
                            );
                            None
                        }
                    }
                } else {
                    None
                };
                let now = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map(|d| d.as_secs() as i64)
                    .unwrap_or(0);
                let rec = HistoryRecord {
                    id: job_id.clone(),
                    filename: meta.filename,
                    dest_path: path,
                    size_bytes: meta.size_bytes,
                    sha256: sha,
                    avg_speed_bps: avg_bps,
                    completed_at: now,
                };
                // Bounded retry on SQLite completion transaction (V4-MED-03 fixed)
                let mut committed = false;
                for (attempt, delay_ms) in [0u64, 250, 750].iter().enumerate() {
                    if *delay_ms > 0 {
                        tokio::time::sleep(Duration::from_millis(*delay_ms)).await;
                    }
                    match db.complete_task_atomically(&rec) {
                        Ok(()) => {
                            committed = true;
                            break;
                        }
                        Err(e) => {
                            AppState::push_log_arc(
                                &logs,
                                &format!(
                                    "ERROR committing completed download (attempt {}): {e}",
                                    attempt + 1
                                ),
                            );
                        }
                    }
                }
                if committed {
                    AppState::release_path_arc(&reserved, &dpath);
                    AppState::push_log_arc(
                        &logs,
                        &format!("INFO: Completed download '{}'.", rec.filename),
                    );
                }
            }
            Some(JobStatus::Paused) => {
                if let Err(e) = db.update_task_state(&job_id, "paused") {
                    AppState::push_log_arc(&logs, &format!("ERROR persisting paused state: {e}"));
                }
            }
            Some(JobStatus::Failed {
                ref code,
                ref message,
            }) => {
                AppState::push_log_arc(
                    &logs,
                    &format!(
                        "ERROR download '{}' failed ({code}): {message}",
                        meta.filename
                    ),
                );
                if let Err(e) = db.update_task_state(&job_id, "failed") {
                    AppState::push_log_arc(&logs, &format!("ERROR persisting failed state: {e}"));
                }
            }
            Some(JobStatus::Cancelled) => {
                AppState::release_path_arc(&reserved, &dpath);
                if let Err(e) = db.delete_task(&job_id) {
                    AppState::push_log_arc(&logs, &format!("ERROR deleting cancelled task: {e}"));
                }
            }
            _ => {}
        }
        monitored.lock().unwrap().remove(&job_id);
    });
}

async fn enqueue_internal(
    state: &AppState,
    existing_id: Option<String>,
    existing_dest: Option<PathBuf>,
    existing_chunk_size: Option<u64>,
    start_paused: bool,
    chat_id: i64,
    message_id: i32,
) -> Result<String, String> {
    let settings = state.db.load_settings()?;
    let (source, raw_name, size) = state.tg.build_chunk_source(chat_id, message_id).await?;
    let base_dir = PathBuf::from(&settings.download_dir);
    std::fs::create_dir_all(&base_dir).map_err(|e| format!("Cannot create download_dir: {e}"))?;

    let dest = match existing_dest {
        Some(p) => {
            let safe = validate_restored_path(&base_dir, &p)?;
            state.reserve_existing_path(&safe)?;
            safe
        }
        None => state.reserve_destination(&base_dir, &raw_name)?,
    };

    let task_chunk_size = existing_chunk_size
        .filter(|&c| is_supported_chunk_size(c))
        .unwrap_or_else(|| {
            if is_supported_chunk_size(settings.chunk_size_bytes) {
                settings.chunk_size_bytes
            } else {
                turbo_engine::chunk::CHUNK_SIZE_512K
            }
        });

    let id = existing_id.unwrap_or_else(|| Uuid::new_v4().to_string());
    let source_id = format!("tg:{chat_id}:{message_id}");
    let spec = JobSpec {
        id: id.clone(),
        source_id,
        dest: dest.clone(),
        size,
    };

    let dest_str = dest.display().to_string();
    let initial_state = if start_paused { "paused" } else { "queued" };
    if let Err(e) = state.db.upsert_task(&PersistedTask {
        id: id.clone(),
        chat_id,
        message_id,
        filename: raw_name.clone(),
        dest_path: dest_str.clone(),
        size_bytes: size,
        chunk_size: task_chunk_size,
        state: initial_state.into(),
    }) {
        AppState::release_path_arc(&state.reserved_paths, &dest);
        return Err(format!("Failed to persist task in SQLite: {e}"));
    }

    state.meta.lock().unwrap().insert(
        id.clone(),
        JobMeta {
            chat_id,
            message_id,
            filename: raw_name.clone(),
            dest_path: dest_str,
            size_bytes: size,
            chunk_size: task_chunk_size,
        },
    );

    if start_paused {
        state
            .queue
            .add_paused_with_chunk_size(spec, source, Some(task_chunk_size));
        state.push_log(&format!(
            "INFO: Restored paused task '{raw_name}' ({size} bytes, chunk={task_chunk_size} B)."
        ));
        return Ok(id);
    }

    state
        .queue
        .add_with_chunk_size(spec, source, Some(task_chunk_size));
    state.push_log(&format!(
        "INFO: Enqueued download '{raw_name}' ({size} bytes, chunk={task_chunk_size} B)."
    ));
    spawn_job_monitor(state, id.clone(), settings.verify_sha256);

    Ok(id)
}

#[tauri::command]
pub async fn dl_enqueue(
    state: State<'_, AppState>,
    chat_id: i64,
    message_id: i32,
) -> Result<String, String> {
    enqueue_internal(&state, None, None, None, false, chat_id, message_id).await
}

#[tauri::command]
pub async fn dl_restore_pending(state: State<'_, AppState>) -> Result<usize, String> {
    let settings = state.db.load_settings()?;
    let pending = state.db.list_pending_tasks()?;
    let mut restored = 0usize;
    let mut failures = Vec::new();
    for t in pending {
        if state.queue.status(&t.id).is_some() {
            continue;
        }
        // Respect `auto_resume`: if disabled, restore pending tasks in paused state so user can resume manually.
        let start_paused = !settings.auto_resume || t.state == "paused" || t.state == "failed";
        match enqueue_internal(
            &state,
            Some(t.id.clone()),
            Some(PathBuf::from(&t.dest_path)),
            Some(t.chunk_size),
            start_paused,
            t.chat_id,
            t.message_id,
        )
        .await
        {
            Ok(_) => restored += 1,
            Err(e) => failures.push(format!("{}: {e}", t.filename)),
        }
    }
    if restored > 0 {
        state.push_log(&format!(
            "INFO: Restored {restored} pending download(s) from SQLite (auto_resume={}).",
            settings.auto_resume
        ));
    }
    if !failures.is_empty() {
        let msg = format!(
            "Failed to restore {} task(s): {}",
            failures.len(),
            failures.join("; ")
        );
        state.push_log(&format!("WARN: {msg}"));
        return Err(msg);
    }
    Ok(restored)
}

#[tauri::command]
pub fn dl_pause(state: State<'_, AppState>, id: String) -> Result<(), String> {
    state.queue.pause(&id);
    state.db.update_task_state(&id, "paused")
}

/// Persists `"queued"` BEFORE starting the job (rolling back if resume fails), then attaches the monitor
/// unconditionally (V4-HIGH-02 & V4-MED-04 fixed).
#[tauri::command]
pub fn dl_resume(state: State<'_, AppState>, id: String) -> Result<bool, String> {
    let settings = state.db.load_settings()?;
    let prev = state.queue.status(&id);
    let prev_label = match prev {
        Some(JobStatus::Failed { .. }) => "failed",
        _ => "paused",
    };
    state.db.update_task_state(&id, "queued")?;
    let ok = state.queue.resume(&id);
    if ok {
        spawn_job_monitor(&state, id, settings.verify_sha256);
    } else {
        let _ = state.db.update_task_state(&id, prev_label);
    }
    Ok(ok)
}

#[tauri::command]
pub fn dl_pause_all(state: State<'_, AppState>) -> Result<usize, String> {
    let mut paused = 0usize;
    for id in state.queue.list_ids() {
        if matches!(
            state.queue.status(&id),
            Some(JobStatus::Running | JobStatus::Queued)
        ) {
            state.queue.pause(&id);
            let _ = state.db.update_task_state(&id, "paused");
            paused += 1;
        }
    }
    if paused > 0 {
        state.push_log(&format!("INFO: Paused {paused} active/queued download(s)."));
    }
    Ok(paused)
}

#[tauri::command]
pub fn dl_resume_all(state: State<'_, AppState>) -> Result<usize, String> {
    let settings = state.db.load_settings()?;
    let mut resumed = 0usize;
    for id in state.queue.list_ids() {
        let st = state.queue.status(&id);
        if matches!(st, Some(JobStatus::Paused | JobStatus::Failed { .. })) {
            let prev = match st {
                Some(JobStatus::Failed { .. }) => "failed",
                _ => "paused",
            };
            if state.db.update_task_state(&id, "queued").is_ok() {
                if state.queue.resume(&id) {
                    spawn_job_monitor(&state, id, settings.verify_sha256);
                    resumed += 1;
                } else {
                    let _ = state.db.update_task_state(&id, prev);
                }
            }
        }
    }
    if resumed > 0 {
        state.push_log(&format!(
            "INFO: Resumed {resumed} paused/failed download(s)."
        ));
    }
    Ok(resumed)
}

#[tauri::command]
pub async fn dl_cancel_all(state: State<'_, AppState>) -> Result<usize, String> {
    let ids: Vec<String> = state
        .queue
        .list_ids()
        .into_iter()
        .filter(|id| {
            matches!(
                state.queue.status(id),
                Some(
                    JobStatus::Queued
                        | JobStatus::Running
                        | JobStatus::Paused
                        | JobStatus::Failed { .. }
                )
            )
        })
        .collect();
    for id in &ids {
        state.queue.cancel(id);
    }
    for id in &ids {
        let _ = state.queue.wait(id).await;
        if let Some(m) = state.meta.lock().unwrap().get(id) {
            AppState::release_path_arc(&state.reserved_paths, &PathBuf::from(&m.dest_path));
        }
        let _ = state.db.delete_task(id);
    }
    if !ids.is_empty() {
        state.push_log(&format!("INFO: Cancelled {} download(s).", ids.len()));
    }
    Ok(ids.len())
}

/// Awaits terminal engine cancellation BEFORE releasing the destination reservation or deleting the DB row (V4-HIGH-03 fixed).
#[tauri::command]
pub async fn dl_cancel(state: State<'_, AppState>, id: String) -> Result<(), String> {
    state.queue.cancel(&id);
    let _ = state.queue.wait(&id).await;
    if let Some(m) = state.meta.lock().unwrap().get(&id) {
        AppState::release_path_arc(&state.reserved_paths, &PathBuf::from(&m.dest_path));
    }
    state.db.delete_task(&id)
}

/// Awaits terminal engine cancellation BEFORE removing the queue entry, meta, or path reservation (V4-HIGH-03 & V4-HIGH-04 fixed).
#[tauri::command]
pub async fn dl_remove(state: State<'_, AppState>, id: String) -> Result<bool, String> {
    state.queue.cancel(&id);
    let _ = state.queue.wait(&id).await;
    let removed = state.queue.remove(&id);
    if let Some(m) = state.meta.lock().unwrap().remove(&id) {
        AppState::release_path_arc(&state.reserved_paths, &PathBuf::from(&m.dest_path));
    }
    state.db.delete_task(&id)?;
    Ok(removed)
}

#[tauri::command]
pub fn dl_clear_history(state: State<'_, AppState>) -> Result<usize, String> {
    let deleted = state.db.clear_history()?;
    state.push_log(&format!(
        "INFO: Cleared {deleted} completed history record(s)."
    ));
    Ok(deleted)
}

#[tauri::command]
pub async fn dl_snapshot(state: State<'_, AppState>) -> Result<EngineSnapshot, String> {
    Ok(state.snapshot().await)
}

#[tauri::command]
pub fn get_settings(state: State<'_, AppState>) -> Result<AppSettings, String> {
    state.db.load_settings()
}

fn validate_settings(s: &AppSettings) -> Result<AppSettings, String> {
    let dir = s.download_dir.trim();
    if dir.is_empty() {
        return Err("Download destination folder cannot be empty.".into());
    }
    if !(1..=8).contains(&s.max_concurrent) {
        return Err("Concurrent downloads must be between 1 and 8.".into());
    }
    if !(1..=32).contains(&s.global_workers) {
        return Err("Global worker budget must be between 1 and 32.".into());
    }
    if !is_supported_chunk_size(s.chunk_size_bytes) {
        return Err(format!(
            "Unsupported chunk size {} bytes. Allowed values: 262144 (256 KiB), 524288 (512 KiB), 1048576 (1 MiB).",
            s.chunk_size_bytes
        ));
    }
    if s.worker_mode != "adaptive" && s.worker_mode != "fixed" {
        return Err("Worker mode must be either 'adaptive' or 'fixed'.".into());
    }
    if !(1..=32).contains(&s.fixed_workers) {
        return Err("Fixed worker count must be between 1 and 32.".into());
    }
    if s.adaptive_min_workers == 0 || s.adaptive_max_workers == 0 || s.adaptive_max_workers > 32 {
        return Err("Adaptive worker bounds must be between 1 and 32.".into());
    }
    if s.adaptive_min_workers > s.adaptive_max_workers {
        return Err("Adaptive minimum workers cannot exceed adaptive maximum workers.".into());
    }
    if s.max_retries > 20 {
        return Err("Max retries per chunk must be between 0 and 20.".into());
    }
    if s.language != "ar" && s.language != "en" {
        return Err("Language must be 'ar' or 'en'.".into());
    }
    if s.theme != "dark" && s.theme != "light" {
        return Err("Theme must be 'dark' or 'light'.".into());
    }
    if !matches!(s.log_level.as_str(), "error" | "warn" | "info" | "debug") {
        return Err("Log level must be 'error', 'warn', 'info', or 'debug'.".into());
    }
    Ok(AppSettings {
        download_dir: dir.to_string(),
        ..s.clone()
    })
}

#[tauri::command]
pub fn update_settings(
    state: State<'_, AppState>,
    settings: AppSettings,
) -> Result<AppSettings, String> {
    let validated = validate_settings(&settings)?;
    state.db.save_settings(&validated)?;
    state.set_log_level(&validated.log_level);
    state
        .queue
        .update_engine_config(build_engine_config(&validated));
    state.queue.reconfigure(QueueConfig {
        max_concurrent: validated.max_concurrent,
        global_workers: validated.global_workers,
    });
    state.push_log(&format!(
        "INFO: Settings updated (chunk={} KiB, mode={}, global_workers={}, max_concurrent={}, retries={}). New chunk size applies to new downloads only.",
        validated.chunk_size_bytes / 1024,
        validated.worker_mode,
        validated.global_workers,
        validated.max_concurrent,
        validated.max_retries
    ));
    Ok(validated)
}

/// Reveals a downloaded file or its containing folder in the OS file explorer without invoking a shell.
#[tauri::command]
pub fn sys_open_folder(state: State<'_, AppState>, path: String) -> Result<(), String> {
    let target = PathBuf::from(path.trim());
    if target.as_os_str().is_empty()
        || target
            .components()
            .any(|c| matches!(c, Component::ParentDir))
    {
        return Err("Invalid file path.".into());
    }
    let resolved = if target.exists() {
        target
    } else if let Some(parent) = target.parent().filter(|p| p.exists()) {
        parent.to_path_buf()
    } else {
        let settings = state.db.load_settings()?;
        let fallback = PathBuf::from(settings.download_dir);
        if fallback.exists() {
            fallback
        } else {
            return Err("File and download folder do not exist on disk.".into());
        }
    };

    #[cfg(target_os = "windows")]
    {
        let mut cmd = Command::new("explorer.exe");
        if resolved.is_file() {
            cmd.arg(format!("/select,{}", resolved.display()));
        } else {
            cmd.arg(&resolved);
        }
        cmd.spawn()
            .map_err(|e| format!("Failed opening File Explorer: {e}"))?;
        Ok(())
    }

    #[cfg(target_os = "macos")]
    {
        let mut cmd = Command::new("open");
        if resolved.is_file() {
            cmd.arg("-R").arg(&resolved);
        } else {
            cmd.arg(&resolved);
        }
        cmd.spawn()
            .map_err(|e| format!("Failed opening Finder: {e}"))?;
        Ok(())
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let dir = if resolved.is_file() {
            resolved.parent().unwrap_or(&resolved)
        } else {
            resolved.as_path()
        };
        Command::new("xdg-open")
            .arg(dir)
            .spawn()
            .map_err(|e| format!("Failed opening file manager: {e}"))?;
        Ok(())
    }
}
