mod commands;
mod db;
mod state;

use tauri::{Manager, RunEvent};

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let app = tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_notification::init())
        .setup(|app| {
            let app_dir = app
                .path()
                .app_data_dir()
                .map_err(|e| format!("Cannot resolve AppData dir: {e}"))?;
            let state = state::AppState::initialize(app_dir)?;
            app.manage(state);
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::auth_status,
            commands::auth_auto_restore,
            commands::auth_diagnostics,
            commands::auth_restore,
            commands::auth_request_code,
            commands::auth_verify_code,
            commands::auth_verify_2fa,
            commands::auth_logout,
            commands::auth_delete_all_data,
            commands::tg_list_chats,
            commands::tg_resolve_link,
            commands::tg_get_chat_avatar,
            commands::tg_list_media,
            commands::tg_export_chat_json,
            commands::tg_export_members_json,
            commands::tg_upload_files,
            commands::tg_forward_messages,
            commands::dl_enqueue,
            commands::dl_enqueue_link,
            commands::dl_restore_pending,
            commands::dl_pause,
            commands::dl_resume,
            commands::dl_pause_all,
            commands::dl_resume_all,
            commands::dl_cancel_all,
            commands::dl_cancel,
            commands::dl_remove,
            commands::dl_clear_history,
            commands::dl_snapshot,
            commands::get_settings,
            commands::update_settings,
            commands::sys_open_folder,
        ])
        .build(tauri::generate_context!())
        .expect("error while building Telegram Turbo Download Manager");

    app.run(|app_handle, event| {
        if let RunEvent::Exit = event {
            // Safe shutdown: flush active download writers & manifests, persist session state
            // without calling Telegram sign_out(), and checkpoint SQLite WAL.
            if let Some(state) = app_handle.try_state::<state::AppState>() {
                tauri::async_runtime::block_on(state.shutdown_gracefully());
            }
        }
    });
}
