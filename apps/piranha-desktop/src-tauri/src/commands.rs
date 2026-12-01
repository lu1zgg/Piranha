//! Tauri v2 IPC commands (`#[tauri::command]`), Multi-Window `MiniHud` lifecycle
//! management, and real-time `"radar://frame"` / `"engine://status"` event bridge.

use piranha_proto::{
    AdminCommand, AdminResponse, RadarFrame, ReplayDaySummary, RunMode, StockInspectorDetail,
};
use tauri::{AppHandle, Emitter, Manager, State, WebviewUrl, WebviewWindowBuilder};

use crate::cloud_client::CloudConnectionConfig;
use crate::os_bridge::{
    dispatch_stock_linkage, ExternalTerminalTarget, LinkageDispatchResult,
};
use crate::router::{EngineSourceRouter, RouterConnectionState, StaticDictSyncResult};

/// Tauri event name carrying live `RadarFrame` pushes to all open windows (`main` & `mini-hud`).
pub const EVENT_RADAR_FRAME: &str = "radar://frame";

/// Tauri event name carrying `RouterConnectionState` transitions to all open windows.
pub const EVENT_ENGINE_STATUS: &str = "engine://status";

/// Webview label for the frameless Always-on-Top `MiniHud` window.
pub const MINI_HUD_WINDOW_LABEL: &str = "mini-hud";

/// Shared Tauri managed application state wrapping `EngineSourceRouter`.
pub struct AppState {
    pub router: EngineSourceRouter,
}

/// Spawns the background event emitter pushing `"radar://frame"` and `"engine://status"`
/// updates to every open window (`main` and `mini-hud`).
pub fn spawn_event_bridge(app_handle: AppHandle, router: EngineSourceRouter) {
    let mut frame_rx = router.subscribe_frames();
    let mut status_rx = router.subscribe_status();
    let initial_status = status_rx.borrow_and_update().clone();
    let _ = app_handle.emit(EVENT_ENGINE_STATUS, &initial_status);

    tauri::async_runtime::spawn(async move {
        loop {
            tokio::select! {
                frame_res = frame_rx.recv() => {
                    match frame_res {
                        Ok(frame) => {
                            let _ = app_handle.emit(EVENT_RADAR_FRAME, &frame);
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                    }
                }
                status_res = status_rx.changed() => {
                    if status_res.is_err() {
                        break;
                    }
                    let status = status_rx.borrow_and_update().clone();
                    let _ = app_handle.emit(EVENT_ENGINE_STATUS, &status);
                }
            }
        }
    });
}

/// Returns the latest cached `RadarFrame` immediately on frontend mount.
#[tauri::command]
pub fn get_latest_frame(state: State<'_, AppState>) -> Result<Option<RadarFrame>, String> {
    Ok(state.router.latest_frame())
}

/// Returns the current dual-mode connection state and active engine source badge.
#[tauri::command]
pub fn get_connection_state(state: State<'_, AppState>) -> Result<RouterConnectionState, String> {
    Ok(state.router.connection_state())
}

/// Switches execution mode (`CloudPreferred`, `LocalOnly`, or `CloudOnly`).
#[tauri::command]
pub async fn set_run_mode(
    state: State<'_, AppState>,
    mode: RunMode,
) -> Result<RouterConnectionState, String> {
    state
        .router
        .set_run_mode(mode)
        .await
        .map_err(|e| e.to_string())
}

/// Connects to a remote `piranha-server` over encrypted `PRNH` binary TCP.
#[tauri::command]
pub async fn connect_cloud(
    state: State<'_, AppState>,
    config: CloudConnectionConfig,
) -> Result<RouterConnectionState, String> {
    state
        .router
        .connect_cloud(config)
        .await
        .map_err(|e| e.to_string())
}

/// Disconnects from the remote `piranha-server` and clears saved auto-reconnect credentials.
#[tauri::command]
pub async fn disconnect_cloud(
    state: State<'_, AppState>,
) -> Result<RouterConnectionState, String> {
    state
        .router
        .disconnect_cloud()
        .await
        .map_err(|e| e.to_string())
}

/// Updates cloud radar push filtering (`filter_st` and `velocity_window_secs`).
#[tauri::command]
pub async fn update_radar_subscription(
    state: State<'_, AppState>,
    filter_st: bool,
    velocity_window_secs: u16,
) -> Result<(), String> {
    state
        .router
        .update_radar_subscription(filter_st, velocity_window_secs)
        .await
        .map_err(|e| e.to_string())
}

/// Queries full intraday curve, five-level book, gene profile, and regulatory headroom for `code`.
#[tauri::command]
pub async fn inspect_stock(
    state: State<'_, AppState>,
    code: String,
) -> Result<Option<StockInspectorDetail>, String> {
    state
        .router
        .inspect_stock(&code)
        .await
        .map_err(|e| e.to_string())
}

/// Lists available archived trading days in the Time-Machine store.
#[tauri::command]
pub async fn query_time_machine_days(
    state: State<'_, AppState>,
) -> Result<Vec<ReplayDaySummary>, String> {
    state
        .router
        .query_time_machine_days()
        .await
        .map_err(|e| e.to_string())
}

/// Queries a historical `RadarFrame` at or immediately preceding `ts_ms` / `time_hhmmss`.
#[tauri::command]
pub async fn query_time_machine_frame(
    state: State<'_, AppState>,
    trading_date: String,
    ts_ms: Option<i64>,
    time_hhmmss: Option<String>,
) -> Result<Option<RadarFrame>, String> {
    let hhmmss = time_hhmmss.unwrap_or_default();
    state
        .router
        .query_time_machine_frame(&trading_date, ts_ms, &hhmmss)
        .await
        .map_err(|e| e.to_string())
}

/// Executes an administrative RPC command on the active engine (Cloud or embedded Local).
#[tauri::command]
pub async fn execute_admin_command(
    state: State<'_, AppState>,
    command: AdminCommand,
) -> Result<AdminResponse, String> {
    state
        .router
        .execute_admin_command(command)
        .await
        .map_err(|e| e.to_string())
}

/// Uploads the client's locally collected residential-IP static stock dictionary to the cloud node.
#[tauri::command]
pub async fn sync_local_dict_to_cloud(
    state: State<'_, AppState>,
) -> Result<StaticDictSyncResult, String> {
    state
        .router
        .sync_local_dict_to_cloud()
        .await
        .map_err(|e| e.to_string())
}

/// Dispatches strict-validated external terminal stock linkage (TDX / THS / Eastmoney / Browser / Clipboard).
#[tauri::command]
pub fn dispatch_external_linkage(
    code: String,
    target: ExternalTerminalTarget,
) -> Result<LinkageDispatchResult, String> {
    dispatch_stock_linkage(&code, target).map_err(|e| e.to_string())
}

/// Opens (or focuses if already open) the frameless Always-on-Top `MiniHud` secondary window.
#[tauri::command]
pub fn open_mini_hud(app: AppHandle) -> Result<(), String> {
    if let Some(existing) = app.get_webview_window(MINI_HUD_WINDOW_LABEL) {
        existing.show().map_err(|e| e.to_string())?;
        existing.set_focus().map_err(|e| e.to_string())?;
        return Ok(());
    }

    WebviewWindowBuilder::new(
        &app,
        MINI_HUD_WINDOW_LABEL,
        WebviewUrl::App("mini-hud.html".into()),
    )
    .title("Piranha MiniHUD")
    .inner_size(360.0, 520.0)
    .min_inner_size(280.0, 320.0)
    .decorations(false)
    .always_on_top(true)
    .resizable(true)
    .build()
    .map_err(|e| e.to_string())?;

    Ok(())
}

/// Closes the `MiniHud` secondary window if currently open.
#[tauri::command]
pub fn close_mini_hud(app: AppHandle) -> Result<(), String> {
    if let Some(win) = app.get_webview_window(MINI_HUD_WINDOW_LABEL) {
        win.close().map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// Toggles the Always-on-Top pinning state of the `MiniHud` window.
#[tauri::command]
pub fn set_mini_hud_always_on_top(app: AppHandle, always_on_top: bool) -> Result<(), String> {
    let win = app
        .get_webview_window(MINI_HUD_WINDOW_LABEL)
        .ok_or_else(|| "MiniHUD 悬浮窗尚未打开".to_string())?;
    win.set_always_on_top(always_on_top)
        .map_err(|e| e.to_string())
}
