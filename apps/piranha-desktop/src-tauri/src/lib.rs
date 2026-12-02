//! `piranha-desktop` Tauri v2 Rust host library.
//!
//! Exports:
//! - `cloud_client`: Encrypted `PRNH` pure-binary TCP client (X25519 + ChaCha20-Poly1305 + Zstd + MsgPack).
//! - `router`: Dual-Mode 3-second Cloud -> Local Auto-Failover `EngineSourceRouter`.
//! - `os_bridge`: Zero-shell-injection cross-platform macOS/Windows external terminal stock linkage.
//! - `commands`: Tauri v2 IPC commands, `MiniHud` multi-window control, and real-time event bridge.

pub mod cloud_client;
pub mod commands;
pub mod credential_store;
pub mod os_bridge;
pub mod router;

use std::path::PathBuf;

use piranha_proto::RunMode;
use tauri::Manager;

use crate::commands::{spawn_event_bridge, AppState};
use crate::router::{EngineSourceRouter, RouterConfig};

fn resolve_local_db_path(app: &tauri::App) -> Result<PathBuf, String> {
    // N7/F8: Fail closed if private app_data_dir cannot be resolved or secured; reject symlinks!
    let mut dir = app
        .path()
        .app_data_dir()
        .map_err(|e| format!("无法解析应用私有数据目录，拒绝降级到公共临时目录: {e}"))?;
    std::fs::create_dir_all(&dir)
        .map_err(|e| format!("创建应用私有数据目录失败 ({}): {e}", dir.display()))?;
    if std::fs::symlink_metadata(&dir)
        .map_err(|e| format!("检查私有数据目录元数据失败: {e}"))?
        .file_type()
        .is_symlink()
    {
        return Err(format!("安全拒绝：私有数据目录为符号链接 ({})", dir.display()));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))
            .map_err(|e| format!("设置私有数据目录 0700 权限失败 ({}): {e}", dir.display()))?;
    }
    dir.push("piranha_local.db");
    if let Ok(meta) = std::fs::symlink_metadata(&dir) {
        if meta.file_type().is_symlink() {
            return Err(format!("安全拒绝：本地数据库路径为符号链接 ({})", dir.display()));
        }
    }
    Ok(dir)
}

/// Builds and launches the Piranha Tauri v2 desktop application.
pub fn run() {
    let builder = tauri::Builder::default()
        .setup(|app| {
            let db_path = resolve_local_db_path(app).map_err(|msg| {
                Box::new(std::io::Error::new(std::io::ErrorKind::PermissionDenied, msg))
                    as Box<dyn std::error::Error>
            })?;
            let config = RouterConfig {
                initial_mode: RunMode::CloudPreferred,
                ..RouterConfig::default()
            };

            let router = tauri::async_runtime::block_on(async {
                EngineSourceRouter::open(&db_path, config)
            })
            .map_err(|e| Box::new(e) as Box<dyn std::error::Error>)?;

            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                for suffix in ["", "-wal", "-shm"] {
                    let p = PathBuf::from(format!("{}{}", db_path.display(), suffix));
                    if let Ok(meta) = std::fs::symlink_metadata(&p) {
                        if meta.file_type().is_symlink() {
                            return Err(Box::new(std::io::Error::new(
                                std::io::ErrorKind::PermissionDenied,
                                format!("安全拒绝：数据库文件为符号链接 ({})", p.display()),
                            )));
                        }
                        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600))
                            .map_err(|e| {
                                Box::new(std::io::Error::new(
                                    std::io::ErrorKind::PermissionDenied,
                                    format!("设置数据库文件 0600 权限失败 ({}): {e}", p.display()),
                                )) as Box<dyn std::error::Error>
                            })?;
                    }
                }
            }

            let app_handle = app.handle().clone();
            spawn_event_bridge(app_handle, router.clone());
            app.manage(AppState::new(router));
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::get_latest_frame,
            commands::get_connection_state,
            commands::set_run_mode,
            commands::probe_server_fingerprint,
            commands::connect_cloud,
            commands::disconnect_cloud,
            commands::get_saved_cloud_config,
            commands::forget_saved_cloud_config,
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
