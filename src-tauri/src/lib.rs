mod commands;
mod db;
mod state;

use tauri::Manager;

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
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
            commands::auth_restore,
            commands::auth_request_code,
            commands::auth_verify_code,
            commands::auth_verify_2fa,
            commands::auth_logout,
            commands::tg_list_chats,
            commands::tg_list_media,
            commands::dl_enqueue,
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
        .run(tauri::generate_context!())
        .expect("error while running Telegram Turbo Download Manager");
}
