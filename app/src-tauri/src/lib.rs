//! The Keepers desktop host. It only marshals: every command is a thin call into
//! `keepers_core::view`, images reach the window through the `keepers` scheme, and the window
//! never computes a score of its own.

pub mod commands;
pub mod protocol;
pub mod state;

use std::sync::Arc;

use tauri::{AppHandle, Emitter, Manager};

use state::{AppConfig, AppState, EventSink};

/// Sends events to the window.
struct WindowEvents(AppHandle);

impl EventSink for WindowEvents {
    fn emit(&self, event: &str, payload: serde_json::Value) {
        // A window that is gone has nobody to tell.
        let _ = self.0.emit(event, payload);
    }
}

/// Starts the app: its configuration from the environment, the log file, the folder dialog,
/// the `keepers` scheme and the commands.
pub fn run() {
    let config = match AppConfig::from_environment() {
        Ok(config) => config,
        Err(message) => {
            eprintln!("{message}");
            std::process::exit(1);
        }
    };
    // Logging is best effort, as in the CLI: a data folder that cannot hold a log does not stop
    // the app. Log lines carry stage names, counts and codes, never paths or pictures.
    if let Ok(dispatch) = keepers_core::logging::file_dispatch(&config.data) {
        let _ = tracing::dispatcher::set_global_default(dispatch);
    }
    let builder = tauri::Builder::default().plugin(tauri_plugin_dialog::init());
    protocol::register(builder)
        .setup(move |app| {
            let events = Arc::new(WindowEvents(app.handle().clone()));
            app.manage(AppState::new(config, events));
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::handlers::app_info,
            commands::handlers::shoot_open,
            commands::handlers::shoot_recent,
            commands::handlers::shoot_forget,
            commands::handlers::shoot_status,
            commands::handlers::analysis_start,
            commands::handlers::job_cancel,
            commands::handlers::frames_page,
            commands::handlers::frame_detail,
            commands::handlers::group_detail,
            commands::handlers::decision_set,
            commands::handlers::decision_undo,
            commands::handlers::decision_redo,
            commands::handlers::cull_get,
            commands::handlers::cull_set,
            commands::handlers::export_plan,
            commands::handlers::export_run,
            commands::handlers::export_undo,
            commands::handlers::models_status,
            commands::handlers::models_download,
            commands::handlers::settings_get,
            commands::handlers::settings_set,
        ])
        .run(tauri::generate_context!())
        .expect("Keepers could not open its window");
}
