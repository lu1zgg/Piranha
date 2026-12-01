//! `piranha-desktop` Tauri v2 Rust host library.
//!
//! Exports:
//! - `cloud_client`: Encrypted `PRNH` pure-binary TCP client (X25519 + ChaCha20-Poly1305 + Zstd + MsgPack).
//! - `router`: Dual-Mode 3-second Cloud -> Local Auto-Failover `EngineSourceRouter`.
//! - `os_bridge`: Zero-shell-injection cross-platform macOS/Windows external terminal stock linkage.
//! - `commands`: Tauri v2 IPC commands, `MiniHud` multi-window control, and real-time event bridge.

pub mod cloud_client;
pub mod commands;
pub mod os_bridge;
pub mod router;

use std::path::PathBuf;

use piranha_proto::RunMode;
use tauri::Manager;

use crate::commands::{spawn_event_bridge, AppState};
use crate::router::{EngineSourceRouter, RouterConfig};

fn resolve_local_db_path(app: &tauri::App) -> PathBuf {
    if let Ok(mut dir) = app.path().app_data_dir() {
        let _ = std::fs::create_dir_all(&dir);
        dir.push("piranha_local.db");
        return dir;
    }
    std::env::temp_dir().join("piranha_local.db")
}

/// Builds and launches the Piranha Tauri v2 desktop application.
pub fn run() {
    let builder = tauri::Builder::default()
        .setup(|app| {
            let db_path = resolve_local_db_path(app);
            let config = RouterConfig {
                initial_mode: RunMode::CloudPreferred,
                ..RouterConfig::default()
            };

            let router = tauri::async_runtime::block_on(async {
                EngineSourceRouter::open(&db_path, config)
            })
            .map_err(|e| Box::new(e) as Box<dyn std::error::Error>)?;

            let app_handle = app.handle().clone();
            spawn_event_bridge(app_handle, router.clone());
            app.manage(AppState { router });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::get_latest_frame,
            commands::get_connection_state,
            commands::set_run_mode,
            commands::connect_cloud,
            commands::disconnect_cloud,
            commands::update_radar_subscription,
            commands::inspect_stock,
            commands::query_time_machine_days,
            commands::query_time_machine_frame,
            commands::execute_admin_command,
            commands::sync_local_dict_to_cloud,
            commands::dispatch_external_linkage,
            commands::open_mini_hud,
            commands::close_mini_hud,
            commands::set_mini_hud_always_on_top,
        ]);

    if let Err(err) = builder.run(tauri::generate_context!()) {
        eprintln!("[piranha-desktop] Tauri host runtime exited with error: {err}");
    }
}
