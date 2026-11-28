use std::path::{Component, PathBuf};
use std::process::Command;
use std::sync::atomic::Ordering;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::Serialize;
use tauri::{AppHandle, State};
use tauri_plugin_notification::NotificationExt;
use turbo_engine::chunk::is_supported_chunk_size;
use turbo_engine::export::{
    ExportChatResult, ExportFilter, ExportMembersResult, ForwardResult, UploadResult,
};
use turbo_engine::manifest::{manifest_path, part_path};
use turbo_engine::queue::JobStatus;
use turbo_engine::sanitize::sanitize_filename;
use turbo_engine::telegram::{
    AutoRestoreResult, ChatsResponse, LiveAuthState, MediaPage, ResolvedLinkResult,
    SavedSessionDiagnostics,
};
use turbo_engine::JobSpec;
use uuid::Uuid;

use crate::db::{
    classify_restored_task_action, AccountMeta, AppSettings, HistoryRecord, PersistedTask,
    RestorePolicyAction,
};
use crate::state::{
    validate_persisted_task_path, AppState, EngineSnapshot, JobMeta, UploadProgressView,
};

#[derive(Debug, Clone, Serialize)]
pub struct FullSessionDiagnostics {
    pub app_data_dir: String,
    pub schema_version: i32,
    pub account_meta: Option<AccountMeta>,
    pub vault: SavedSessionDiagnostics,
}

struct EnqueueRequest {
    existing_id: Option<String>,
    existing_dest: Option<PathBuf>,
    existing_chunk_size: Option<u64>,
    existing_peer_hex: Option<String>,
    existing_media_id: Option<i64>,
    existing_size: Option<u64>,
    start_paused: bool,
    chat_id: i64,
    message_id: i32,
    date_unix: Option<i64>,
}

fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn persist_account_meta_if_ready(state: &AppState, auth: &LiveAuthState, api_id: Option<i32>) {
    if let LiveAuthState::Ready { account } = auth {
        let resolved_api_id = api_id
            .or_else(|| state.tg.diagnostics().saved_api_id)
            .unwrap_or(0);
        let _ = state.db.save_account_meta(&AccountMeta {
            api_id: resolved_api_id,
            account_id: account.id,
            first_name: account.first_name.clone(),
            username: account.username.clone(),
            phone: account.phone.clone(),
            session_version: 1,
            last_restored_at: now_unix(),
        });
    }
}

#[tauri::command]
pub async fn auth_status(state: State<'_, AppState>) -> Result<LiveAuthState, String> {
    if let Some(warn) = state.tg.take_warning().await {
        state.push_log(&format!("WARN: {warn}"));
    }
    Ok(state.tg.status().await)
}

/// V12 Automatic Startup Session Restoration:
/// Automatically restores the saved DPAPI-encrypted Telegram session and API credentials
/// without requiring re-login on app restart or in-place upgrade.
#[tauri::command]
pub async fn auth_auto_restore(state: State<'_, AppState>) -> Result<AutoRestoreResult, String> {
    state.push_log("INFO: Checking saved DPAPI Telegram session for automatic restore...");
    let res = state.tg.auto_restore().await;
    if res.restored {
        persist_account_meta_if_ready(&state, &res.state, res.saved_api_id);
        state.push_log("INFO: Telegram session restored successfully.");
    }
    if let Some(ref w) = res.warning {
        state.push_log(&format!("WARN: {w}"));
    }
    if let Some(ref e) = res.error {
        state.push_log(&format!("WARN: Auto-restore notice: {e}"));
    }
    Ok(res)
}

#[tauri::command]
pub fn auth_diagnostics(state: State<'_, AppState>) -> Result<FullSessionDiagnostics, String> {
    Ok(FullSessionDiagnostics {
        app_data_dir: state.app_data_dir.to_string_lossy().to_string(),
        schema_version: state.db.schema_version().unwrap_or(0),
        account_meta: state.db.load_account_meta().unwrap_or(None),
        vault: state.tg.diagnostics(),
    })
}

#[tauri::command]
pub async fn auth_restore(
    state: State<'_, AppState>,
    api_id: i32,
    api_hash: String,
) -> Result<LiveAuthState, String> {
    state.push_log("INFO: Connecting to Telegram MTProto and restoring DPAPI session...");
    let st = state.tg.connect_and_restore(api_id, api_hash).await?;
    persist_account_meta_if_ready(&state, &st, Some(api_id));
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
    let st = state.tg.request_login_code(api_id, api_hash, phone).await?;
    persist_account_meta_if_ready(&state, &st, Some(api_id));
    Ok(st)
}

#[tauri::command]
pub async fn auth_verify_code(
    state: State<'_, AppState>,
    code: String,
) -> Result<LiveAuthState, String> {
    state.push_log("INFO: Verifying login code...");
    let st = state.tg.sign_in_code(&code).await?;
    persist_account_meta_if_ready(&state, &st, None);
    Ok(st)
}

#[tauri::command]
pub async fn auth_verify_2fa(
    state: State<'_, AppState>,
    password: String,
) -> Result<LiveAuthState, String> {
    state.push_log("INFO: Verifying 2FA SRP password...");
    let st = state.tg.verify_2fa_password(&password).await?;
    persist_account_meta_if_ready(&state, &st, None);
    Ok(st)
}

#[tauri::command]
pub async fn auth_logout(
    state: State<'_, AppState>,
    wipe_credentials: Option<bool>,
) -> Result<(), String> {
    let wipe = wipe_credentials.unwrap_or(false);
    state.push_log(&format!(
        "INFO: Explicit user logout (wipe_credentials={wipe})."
    ));
    let res = state.tg.logout_with_options(wipe).await;
    let _ = state.db.clear_account_meta();
    res
}

/// Explicit opt-in "Delete All User Data" action (requires explicit UI confirmation).
/// Signs out, deletes DPAPI session & credential vaults, cancels pending jobs, and wipes SQLite tables.
#[tauri::command]
pub async fn auth_delete_all_data(state: State<'_, AppState>) -> Result<(), String> {
    state.push_log("WARN: Explicit 'Delete All User Data' confirmed by user.");
    let ids = state.queue.list_ids();
    for id in &ids {
        state.queue.cancel(id);
    }
    for id in &ids {
        let _ = state.queue.wait(id).await;
        let _ = state.queue.remove(id);
    }
    state.meta.lock().unwrap().clear();
    state.reserved_paths.lock().unwrap().clear();

    let logout_res = state.tg.logout_with_options(true).await;
    let db_res = state.db.clear_all_user_data();
    state.apply_runtime_settings(&AppSettings::default());

    match (logout_res, db_res) {
        (Ok(()), Ok(())) => Ok(()),
        (Err(e1), Err(e2)) => Err(format!("{e1}; {e2}")),
        (Err(e), Ok(())) | (Ok(()), Err(e)) => Err(e),
    }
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
        .list_chats(limit.unwrap_or(150).min(250), force)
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
pub async fn tg_resolve_link(
    state: State<'_, AppState>,
    link_or_username: String,
) -> Result<ResolvedLinkResult, String> {
    state.push_log(&format!(
        "INFO: Resolving Telegram target '{link_or_username}'..."
    ));
    let res = state.tg.resolve_link_or_username(&link_or_username).await;
    if let Err(ref e) = res {
        state.push_log(&format!("WARN: tg_resolve_link failed: {e}"));
    }
    res
}

#[tauri::command]
pub async fn tg_get_chat_avatar(
    state: State<'_, AppState>,
    chat_id: i64,
) -> Result<Option<String>, String> {
    state.tg.get_chat_avatar(chat_id).await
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

#[tauri::command]
pub async fn tg_export_chat_json(
    state: State<'_, AppState>,
    chat_id: i64,
    filter: ExportFilter,
    output_path: Option<String>,
) -> Result<ExportChatResult, String> {
    let target_path = if filter.dry_run {
        None
    } else if let Some(raw) = output_path.filter(|s| !s.trim().is_empty()) {
        let p = PathBuf::from(raw.trim());
        if p.components().any(|c| matches!(c, Component::ParentDir)) {
            return Err("Export path cannot contain parent traversal components".into());
        }
        Some(p)
    } else {
        let settings = state.db.load_settings()?;
        let base = PathBuf::from(&settings.download_dir);
        let safe_name =
            sanitize_filename(&format!("telegram_export_{chat_id}_{}.json", now_unix()));
        Some(base.join(safe_name))
    };

    let res = state
        .tg
        .export_chat_json(chat_id, filter, target_path.as_deref())
        .await?;
    state.push_log(&format!(
        "INFO: Chat JSON export (chat={chat_id}, dry_run={}, matched={}/{}).",
        res.dry_run, res.matched_messages, res.scanned_messages
    ));
    Ok(res)
}

#[tauri::command]
pub async fn tg_export_members_json(
    state: State<'_, AppState>,
    chat_id: i64,
    limit: Option<usize>,
    dry_run: Option<bool>,
    output_path: Option<String>,
) -> Result<ExportMembersResult, String> {
    let is_dry = dry_run.unwrap_or(false);
    let target_path = if is_dry {
        None
    } else if let Some(raw) = output_path.filter(|s| !s.trim().is_empty()) {
        let p = PathBuf::from(raw.trim());
        if p.components().any(|c| matches!(c, Component::ParentDir)) {
            return Err("Export path cannot contain parent traversal components".into());
        }
        Some(p)
    } else {
        let settings = state.db.load_settings()?;
        let base = PathBuf::from(&settings.download_dir);
        let safe_name =
            sanitize_filename(&format!("telegram_members_{chat_id}_{}.json", now_unix()));
        Some(base.join(safe_name))
    };

    let res = state
        .tg
        .export_members_json(
            chat_id,
            limit.unwrap_or(500),
            is_dry,
            target_path.as_deref(),
        )
        .await?;
    state.push_log(&format!(
        "INFO: Member export (chat={chat_id}, dry_run={}, total={}).",
        res.dry_run, res.total_members
    ));
    Ok(res)
}

#[tauri::command]
pub async fn tg_upload_files(
    state: State<'_, AppState>,
    chat_id: i64,
    file_paths: Vec<String>,
    caption: Option<String>,
    as_album: Option<bool>,
) -> Result<UploadResult, String> {
    let paths: Vec<PathBuf> = file_paths
        .into_iter()
        .map(|s| PathBuf::from(s.trim()))
        .collect();
    for p in &paths {
        if p.as_os_str().is_empty() || p.components().any(|c| matches!(c, Component::ParentDir)) {
            return Err("Invalid upload file path".into());
        }
    }

    let progress_slot = state.upload_progress.clone();
    let res = state
        .tg
        .upload_files(
            chat_id,
            &paths,
            caption.as_deref().unwrap_or(""),
            as_album.unwrap_or(false),
            move |done, total, idx, count, name| {
                *progress_slot.lock().unwrap() = Some(UploadProgressView {
                    active: done < total,
                    done_bytes: done,
                    total_bytes: total,
                    file_index: idx,
                    total_files: count,
                    current_file: name.to_string(),
                });
            },
        )
        .await;
    *state.upload_progress.lock().unwrap() = None;

    match &res {
        Ok(up) => state.push_log(&format!(
            "INFO: Uploaded {} file(s) ({} bytes, album={}) to chat {chat_id}.",
            up.uploaded_files, up.total_bytes, up.as_album
        )),
        Err(e) => state.push_log(&format!("WARN: Upload failed: {e}")),
    }
    res
}

#[tauri::command]
pub async fn tg_forward_messages(
    state: State<'_, AppState>,
    source_chat_id: i64,
    destination_chat_id: i64,
    message_ids: Vec<i32>,
    drop_author: Option<bool>,
    dry_run: Option<bool>,
) -> Result<ForwardResult, String> {
    let res = state
        .tg
        .forward_messages(
            source_chat_id,
            destination_chat_id,
            &message_ids,
            drop_author.unwrap_or(false),
            dry_run.unwrap_or(false),
        )
        .await?;
    state.push_log(&format!(
        "INFO: {} (dry_run={}).",
        res.preview_summary, res.dry_run
    ));
    Ok(res)
}

/// Centralized, idempotent completion monitor reading live persisted settings
/// (`verify_sha256`, `notifications`, `log_level`) at completion/failure time.
fn spawn_job_monitor(app: AppHandle, state: &AppState, job_id: String) {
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
    let shutting_down = state.shutting_down.clone();
    let logs = state.logs.clone();
    let log_level = state.log_level.clone();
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
                let live_settings = db.load_settings().unwrap_or_default();
                let sha = if live_settings.verify_sha256 {
                    let p = dpath.clone();
                    match tokio::task::spawn_blocking(move || {
                        turbo_engine::hash::sha256_file_hex(&p)
                    })
                    .await
                    {
                        Ok(Ok(hex_hash)) => Some(hex_hash),
                        Ok(Err(e)) => {
                            AppState::push_log_filtered(
                                &logs,
                                &log_level,
                                &format!("ERROR computing SHA-256 for '{}': {e}", meta.filename),
                            );
                            None
                        }
                        Err(e) => {
                            AppState::push_log_filtered(
                                &logs,
                                &log_level,
                                &format!("ERROR joining SHA-256 task for '{}': {e}", meta.filename),
                            );
                            None
                        }
                    }
                } else {
                    None
                };
                let now = now_unix();
                let rec = HistoryRecord {
                    id: job_id.clone(),
                    filename: meta.filename,
                    dest_path: path,
                    size_bytes: meta.size_bytes,
                    sha256: sha,
                    avg_speed_bps: avg_bps,
                    completed_at: now,
                };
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
                            AppState::push_log_filtered(
                                &logs,
                                &log_level,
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
                    AppState::push_log_filtered(
                        &logs,
                        &log_level,
                        &format!("INFO: Completed download '{}'.", rec.filename),
                    );
                    if live_settings.notifications {
                        let _ = app
                            .notification()
                            .builder()
                            .title("Download Complete")
                            .body(format!("{} finished downloading.", rec.filename))
                            .show();
                    }
                }
            }
            Some(JobStatus::Paused) => {
                // During graceful app shutdown, leave SQLite `state` intact (e.g. "queued") so
                // `auto_resume: true` can resume automatically on next launch.
                if !shutting_down.load(Ordering::SeqCst) {
                    if let Err(e) = db.update_task_state(&job_id, "paused") {
                        AppState::push_log_filtered(
                            &logs,
                            &log_level,
                            &format!("ERROR persisting paused state: {e}"),
                        );
                    }
                }
            }
            Some(JobStatus::Failed {
                ref code,
                ref message,
            }) => {
                let live_settings = db.load_settings().unwrap_or_default();
                AppState::push_log_filtered(
                    &logs,
                    &log_level,
                    &format!(
                        "ERROR download '{}' failed ({code}): {message}",
                        meta.filename
                    ),
                );
                if let Err(e) = db.update_task_state(&job_id, "failed") {
                    AppState::push_log_filtered(
                        &logs,
                        &log_level,
                        &format!("ERROR persisting failed state: {e}"),
                    );
                }
                if live_settings.notifications {
                    let _ = app
                        .notification()
                        .builder()
                        .title("Download Failed")
                        .body(format!("{} ({code})", meta.filename))
                        .show();
                }
            }
            Some(JobStatus::Cancelled) => {
                AppState::release_path_arc(&reserved, &dpath);
                if let Err(e) = db.delete_task(&job_id) {
                    AppState::push_log_filtered(
                        &logs,
                        &log_level,
                        &format!("ERROR deleting cancelled task: {e}"),
                    );
                }
            }
            _ => {}
        }
        monitored.lock().unwrap().remove(&job_id);
    });
}

async fn enqueue_internal(
    app: &AppHandle,
    state: &AppState,
    req: EnqueueRequest,
) -> Result<String, String> {
    let settings = state.db.load_settings()?;
    let built = state
        .tg
        .build_chunk_source_with_hint(
            req.chat_id,
            req.message_id,
            req.existing_peer_hex.as_deref(),
            req.existing_media_id,
            req.existing_size,
        )
        .await?;
    let source = built.source;
    let raw_name = built.filename;
    let size = built.size;
    let base_dir = PathBuf::from(&settings.download_dir);
    std::fs::create_dir_all(&base_dir).map_err(|e| format!("Cannot create download_dir: {e}"))?;

    let dest = match req.existing_dest {
        Some(p) => {
            let safe = validate_persisted_task_path(&base_dir, &p)?;
            state.reserve_existing_path(&safe)?;
            safe
        }
        None => {
            let channel_title = state.tg.get_cached_chat_title(req.chat_id).await;
            let ts = req.date_unix.unwrap_or_else(now_unix);
            state.reserve_organized_destination(
                &base_dir,
                channel_title.as_deref(),
                ts,
                &raw_name,
                settings.organize_by_channel,
            )?
        }
    };

    let task_chunk_size = req
        .existing_chunk_size
        .filter(|&c| is_supported_chunk_size(c))
        .unwrap_or_else(|| {
            if is_supported_chunk_size(settings.chunk_size_bytes) {
                settings.chunk_size_bytes
            } else {
                turbo_engine::chunk::CHUNK_SIZE_512K
            }
        });

    let id = req
        .existing_id
        .unwrap_or_else(|| Uuid::new_v4().to_string());
    let source_id = format!("tg:{}:{}", req.chat_id, req.message_id);
    let spec = JobSpec {
        id: id.clone(),
        source_id,
        dest: dest.clone(),
        size,
    };

    let dest_str = dest.display().to_string();
    let initial_state = if req.start_paused { "paused" } else { "queued" };
    if let Err(e) = state.db.upsert_task(&PersistedTask {
        id: id.clone(),
        chat_id: req.chat_id,
        message_id: req.message_id,
        filename: raw_name.clone(),
        dest_path: dest_str.clone(),
        size_bytes: size,
        chunk_size: task_chunk_size,
        state: initial_state.into(),
        peer_hex: Some(built.peer_hex),
        media_id: Some(built.media_id),
    }) {
        AppState::release_path_arc(&state.reserved_paths, &dest);
        return Err(format!("Failed to persist task in SQLite: {e}"));
    }

    state.meta.lock().unwrap().insert(
        id.clone(),
        JobMeta {
            chat_id: req.chat_id,
            message_id: req.message_id,
            filename: raw_name.clone(),
            dest_path: dest_str,
            size_bytes: size,
            chunk_size: task_chunk_size,
        },
    );

    if req.start_paused {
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
    spawn_job_monitor(app.clone(), state, id.clone());

    Ok(id)
}

#[tauri::command]
pub async fn dl_enqueue(
    app: AppHandle,
    state: State<'_, AppState>,
    chat_id: i64,
    message_id: i32,
) -> Result<String, String> {
    enqueue_internal(
        &app,
        &state,
        EnqueueRequest {
            existing_id: None,
            existing_dest: None,
            existing_chunk_size: None,
            existing_peer_hex: None,
            existing_media_id: None,
            existing_size: None,
            start_paused: false,
            chat_id,
            message_id,
            date_unix: None,
        },
    )
    .await
}

/// Direct `t.me/<channel>/<msg_id>` or `t.me/c/<id>/<msg_id>` download command (TDL parity).
#[tauri::command]
pub async fn dl_enqueue_link(
    app: AppHandle,
    state: State<'_, AppState>,
    link: String,
    include_album: Option<bool>,
) -> Result<Vec<String>, String> {
    let resolved = state.tg.resolve_link_or_username(&link).await?;
    let Some(msg_id) = resolved.message_id else {
        return Err(
            "Link points to a channel/user rather than a specific message ID. Open it in the browser or include /<message_id>."
                .into(),
        );
    };

    let settings = state.db.load_settings()?;
    let use_album =
        include_album.unwrap_or(settings.download_albums) && resolved.album_items.len() > 1;
    let mut enqueued_ids = Vec::new();
    if use_album {
        let filtered_items: Vec<_> = resolved
            .album_items
            .iter()
            .filter(|item| settings.download_photos || item.media_kind != "photo")
            .collect();
        if filtered_items.is_empty() {
            return Err("Photo downloads are disabled in Settings.".into());
        }
        for item in filtered_items {
            let job_id = enqueue_internal(
                &app,
                &state,
                EnqueueRequest {
                    existing_id: None,
                    existing_dest: None,
                    existing_chunk_size: None,
                    existing_peer_hex: None,
                    existing_media_id: None,
                    existing_size: None,
                    start_paused: false,
                    chat_id: item.chat_id,
                    message_id: item.message_id,
                    date_unix: Some(item.date_unix),
                },
            )
            .await?;
            enqueued_ids.push(job_id);
        }
    } else {
        if !settings.download_photos
            && resolved
                .media_item
                .as_ref()
                .is_some_and(|m| m.media_kind == "photo")
        {
            return Err("Photo downloads are disabled in Settings.".into());
        }
        let date_unix = resolved.media_item.as_ref().map(|m| m.date_unix);
        let job_id = enqueue_internal(
            &app,
            &state,
            EnqueueRequest {
                existing_id: None,
                existing_dest: None,
                existing_chunk_size: None,
                existing_peer_hex: None,
                existing_media_id: None,
                existing_size: None,
                start_paused: false,
                chat_id: resolved.chat.id,
                message_id: msg_id,
                date_unix,
            },
        )
        .await?;
        enqueued_ids.push(job_id);
    }
    Ok(enqueued_ids)
}

#[tauri::command]
pub async fn dl_restore_pending(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<usize, String> {
    let settings = state.db.load_settings()?;
    let pending = state.db.list_pending_tasks()?;
    let mut restored = 0usize;
    let mut reconciled = 0usize;
    let mut failures = Vec::new();
    for t in pending {
        if state.queue.status(&t.id).is_some() {
            continue;
        }
        let action = classify_restored_task_action(&t.state, settings.auto_resume);
        if action == RestorePolicyAction::SkipAndCleanup {
            let _ = state.db.delete_task(&t.id);
            continue;
        }

        // Reconcile crash window where `.part` was atomically renamed to `dest_path` just before
        // SQLite `complete_task_atomically` committed.
        let dest_path = PathBuf::from(&t.dest_path);
        if dest_path.exists()
            && !part_path(&dest_path).exists()
            && !manifest_path(&dest_path).exists()
            && std::fs::metadata(&dest_path)
                .map(|m| m.len() == t.size_bytes)
                .unwrap_or(false)
        {
            let sha = if settings.verify_sha256 {
                let p = dest_path.clone();
                tokio::task::spawn_blocking(move || turbo_engine::hash::sha256_file_hex(&p))
                    .await
                    .ok()
                    .and_then(Result::ok)
            } else {
                None
            };
            let rec = HistoryRecord {
                id: t.id.clone(),
                filename: t.filename.clone(),
                dest_path: t.dest_path.clone(),
                size_bytes: t.size_bytes,
                sha256: sha,
                avg_speed_bps: 0.0,
                completed_at: now_unix(),
            };
            if state.db.complete_task_atomically(&rec).is_ok() {
                reconciled += 1;
                continue;
            }
        }

        let start_paused = action == RestorePolicyAction::RestorePaused;
        match enqueue_internal(
            &app,
            &state,
            EnqueueRequest {
                existing_id: Some(t.id.clone()),
                existing_dest: Some(dest_path),
                existing_chunk_size: Some(t.chunk_size),
                existing_peer_hex: t.peer_hex.clone(),
                existing_media_id: t.media_id,
                existing_size: Some(t.size_bytes),
                start_paused,
                chat_id: t.chat_id,
                message_id: t.message_id,
                date_unix: None,
            },
        )
        .await
        {
            Ok(_) => restored += 1,
            Err(e) => failures.push(format!("{}: {e}", t.filename)),
        }
    }
    if restored > 0 || reconciled > 0 {
        state.push_log(&format!(
            "INFO: Restored {restored} pending download(s) and reconciled {reconciled} completed file(s) from SQLite (auto_resume={}).",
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

#[tauri::command]
pub fn dl_resume(app: AppHandle, state: State<'_, AppState>, id: String) -> Result<bool, String> {
    let prev = state.queue.status(&id);
    let prev_label = match prev {
        Some(JobStatus::Failed { .. }) => "failed",
        _ => "paused",
    };
    state.db.update_task_state(&id, "queued")?;
    let ok = state.queue.resume(&id);
    if ok {
        spawn_job_monitor(app, &state, id);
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
pub fn dl_resume_all(app: AppHandle, state: State<'_, AppState>) -> Result<usize, String> {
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
                    spawn_job_monitor(app.clone(), &state, id);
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

#[tauri::command]
pub async fn dl_cancel(state: State<'_, AppState>, id: String) -> Result<(), String> {
    state.queue.cancel(&id);
    let _ = state.queue.wait(&id).await;
    if let Some(m) = state.meta.lock().unwrap().get(&id) {
        AppState::release_path_arc(&state.reserved_paths, &PathBuf::from(&m.dest_path));
    }
    state.db.delete_task(&id)
}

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
    if dir.contains('\0')
        || PathBuf::from(dir)
            .components()
            .any(|c| matches!(c, Component::ParentDir))
    {
        return Err(
            "Download destination folder cannot contain parent traversal ('..') or NUL characters."
                .into(),
        );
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
    state.apply_runtime_settings(&validated);
    state.push_log(&format!(
        "INFO: Settings updated (chunk={} KiB, mode={}, global_workers={}, max_concurrent={}, organize={}).",
        validated.chunk_size_bytes / 1024,
        validated.worker_mode,
        validated.global_workers,
        validated.max_concurrent,
        validated.organize_by_channel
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_settings_rejects_unsafe_paths_and_out_of_range_values() {
        let valid = AppSettings::default();
        assert!(validate_settings(&valid).is_ok());

        let traversal = AppSettings {
            download_dir: "C:\\Downloads\\..\\Windows".into(),
            ..AppSettings::default()
        };
        assert!(validate_settings(&traversal).is_err());

        let nul_path = AppSettings {
            download_dir: "C:\\Downloads\\bad\0dir".into(),
            ..AppSettings::default()
        };
        assert!(validate_settings(&nul_path).is_err());

        let bad_chunk = AppSettings {
            chunk_size_bytes: 123_456,
            ..AppSettings::default()
        };
        assert!(validate_settings(&bad_chunk).is_err());

        let inverted_adaptive = AppSettings {
            adaptive_min_workers: 10,
            adaptive_max_workers: 4,
            ..AppSettings::default()
        };
        assert!(validate_settings(&inverted_adaptive).is_err());
    }
}
