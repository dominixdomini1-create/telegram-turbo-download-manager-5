use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use tauri::State;
use turbo_engine::queue::{JobStatus, QueueConfig};
use turbo_engine::telegram::{ChatSummary, LiveAuthState, MediaItem};
use turbo_engine::JobSpec;
use uuid::Uuid;

use crate::db::{AppSettings, HistoryRecord, PersistedTask};
use crate::state::{validate_restored_path, AppState, EngineSnapshot, JobMeta};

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
    state.push_log("Connecting to Telegram MTProto and restoring DPAPI session...");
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
    state.push_log("Requesting Telegram login code...");
    state.tg.request_login_code(api_id, api_hash, phone).await
}

#[tauri::command]
pub async fn auth_verify_code(
    state: State<'_, AppState>,
    code: String,
) -> Result<LiveAuthState, String> {
    state.push_log("Verifying login code...");
    state.tg.sign_in_code(&code).await
}

#[tauri::command]
pub async fn auth_verify_2fa(
    state: State<'_, AppState>,
    password: String,
) -> Result<LiveAuthState, String> {
    state.push_log("Verifying 2FA SRP password...");
    state.tg.verify_2fa_password(&password).await
}

#[tauri::command]
pub async fn auth_logout(state: State<'_, AppState>) -> Result<(), String> {
    state.push_log("Signing out and wiping DPAPI session vault.");
    state.tg.logout().await
}

#[tauri::command]
pub async fn tg_list_chats(
    state: State<'_, AppState>,
    limit: Option<usize>,
) -> Result<Vec<ChatSummary>, String> {
    state.tg.list_chats(limit.unwrap_or(50).min(200)).await
}

#[tauri::command]
pub async fn tg_list_media(
    state: State<'_, AppState>,
    chat_id: i64,
    limit: Option<usize>,
) -> Result<Vec<MediaItem>, String> {
    state
        .tg
        .list_media(chat_id, limit.unwrap_or(50).min(200))
        .await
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
                }
            }
            Some(JobStatus::Paused) => {
                if let Err(e) = db.update_task_state(&job_id, "paused") {
                    AppState::push_log_arc(&logs, &format!("ERROR persisting paused state: {e}"));
                }
            }
            Some(JobStatus::Failed { .. }) => {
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
        state: initial_state.into(),
    }) {
        AppState::release_path_arc(&state.reserved_paths, &dest);
        return Err(format!("Failed to persist task in SQLite: {e}"));
    }

    state.meta.lock().unwrap().insert(
        id.clone(),
        JobMeta {
            filename: raw_name.clone(),
            dest_path: dest_str,
            size_bytes: size,
        },
    );

    if start_paused {
        state.queue.add_paused(spec, source);
        state.push_log(&format!(
            "Restored paused task '{raw_name}' ({size} bytes)."
        ));
        return Ok(id);
    }

    state.queue.add(spec, source);
    state.push_log(&format!("Enqueued download '{raw_name}' ({size} bytes)."));
    spawn_job_monitor(state, id.clone(), settings.verify_sha256);

    Ok(id)
}

#[tauri::command]
pub async fn dl_enqueue(
    state: State<'_, AppState>,
    chat_id: i64,
    message_id: i32,
) -> Result<String, String> {
    enqueue_internal(&state, None, None, false, chat_id, message_id).await
}

#[tauri::command]
pub async fn dl_restore_pending(state: State<'_, AppState>) -> Result<usize, String> {
    let pending = state.db.list_pending_tasks()?;
    let mut restored = 0usize;
    let mut failures = Vec::new();
    for t in pending {
        if state.queue.status(&t.id).is_some() {
            continue;
        }
        let start_paused = t.state == "paused" || t.state == "failed";
        match enqueue_internal(
            &state,
            Some(t.id.clone()),
            Some(PathBuf::from(&t.dest_path)),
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
            "Restored {restored} pending download(s) from SQLite."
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
pub fn dl_snapshot(state: State<'_, AppState>) -> EngineSnapshot {
    state.snapshot()
}

#[tauri::command]
pub fn get_settings(state: State<'_, AppState>) -> Result<AppSettings, String> {
    state.db.load_settings()
}

#[tauri::command]
pub fn update_settings(
    state: State<'_, AppState>,
    settings: AppSettings,
) -> Result<AppSettings, String> {
    if settings.download_dir.trim().is_empty() {
        return Err("download_dir cannot be empty".into());
    }
    let bounded = AppSettings {
        max_concurrent: settings.max_concurrent.clamp(1, 8),
        global_workers: settings.global_workers.clamp(1, 32),
        ..settings
    };
    state.db.save_settings(&bounded)?;
    state.queue.reconfigure(QueueConfig {
        max_concurrent: bounded.max_concurrent,
        global_workers: bounded.global_workers,
    });
    state.push_log("Settings updated, persisted to SQLite, and applied to shared WorkerBudgetGate (admission limits apply immediately; active jobs drain cleanly).");
    Ok(bounded)
}
