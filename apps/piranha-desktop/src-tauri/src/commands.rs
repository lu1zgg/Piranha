//! Tauri v2 IPC commands (`#[tauri::command]`), Multi-Window `MiniHud` lifecycle
//! management, and real-time `"radar://frame"` / `"engine://status"` event bridge.

use piranha_proto::{
    AdminCommand, AdminResponse, RadarFrame, ReplayDaySummary, RunMode, StockInspectorDetail,
};
use tauri::{AppHandle, Emitter, Manager, State, WebviewUrl, WebviewWindow, WebviewWindowBuilder};

use crate::cloud_client::CloudConnectionConfig;
use crate::os_bridge::{
    dispatch_stock_linkage, ExternalTerminalTarget, LinkageDispatchResult,
};
use crate::router::{
    EngineSourceRouter, RouterConnectionState, SavedCloudConfig, StaticDictSyncResult,
};

/// Webview label for the primary workstation window (the ONLY window allowed to invoke
/// privileged connection, admin, or mode-control commands, `N6`).
pub const MAIN_WINDOW_LABEL: &str = "main";

/// Tauri event name carrying live `RadarFrame` pushes to all open windows (`main` & `mini-hud`).
pub const EVENT_RADAR_FRAME: &str = "radar://frame";

/// Tauri event name carrying `RouterConnectionState` transitions to all open windows.
pub const EVENT_ENGINE_STATUS: &str = "engine://status";

/// Webview label for the frameless Always-on-Top `MiniHud` window.
pub const MINI_HUD_WINDOW_LABEL: &str = "mini-hud";

const MAX_IPC_ADDR_LEN: usize = 256;
const MAX_IPC_USERNAME_LEN: usize = 64;
const MAX_IPC_PASSWORD_LEN: usize = 256;
const MAX_IPC_DEVICE_LEN: usize = 64;
const MAX_IPC_COOKIE_LEN: usize = 8_192;
const MAX_IPC_STRATEGY_LIST_ITEMS: usize = 256;
const MAX_IPC_CONCURRENT_ADMIN_CALLS: usize = 8;

#[inline]
fn require_main_window(window: &WebviewWindow) -> Result<(), String> {
    if window.label() != MAIN_WINDOW_LABEL {
        return Err("安全策略拒绝：仅主工作台窗口允许调用该控制接口".to_string());
    }
    Ok(())
}

fn validate_admin_command_bounds(command: &AdminCommand) -> Result<(), String> {
    match command {
        AdminCommand::UpdateThsCookie { cookie } if cookie.len() > MAX_IPC_COOKIE_LEN => {
            Err("Cookie 字符串超过最大允许长度 (8 KiB)".to_string())
        }
        AdminCommand::ChangePassword {
            new_username,
            old_password,
            new_password,
        } => {
            if let Some(u) = new_username {
                if u.len() > MAX_IPC_USERNAME_LEN {
                    return Err("新用户名长度超限".to_string());
                }
            }
            if old_password.len() > MAX_IPC_PASSWORD_LEN
                || new_password.len() > MAX_IPC_PASSWORD_LEN
            {
                return Err("口令长度超限".to_string());
            }
            Ok(())
        }
        AdminCommand::KickSession { session_id } if session_id.len() > 128 => {
            Err("会话 ID 长度超限".to_string())
        }
        AdminCommand::DeleteReplayDay { trading_date }
        | AdminCommand::ExportReplayDay { trading_date }
            if trading_date.len() > 16 =>
        {
            Err("交易日参数长度超限".to_string())
        }
        AdminCommand::SwitchPrimaryProvider {
            category,
            provider_id,
        } => {
            if category.len() > 32 || provider_id.len() > 64 {
                return Err("数据源切换参数长度超限".to_string());
            }
            Ok(())
        }
        AdminCommand::UpdateStrategyConfig(cfg) => {
            if cfg.stopwords.len() > MAX_IPC_STRATEGY_LIST_ITEMS
                || cfg.holiday_dates.len() > MAX_IPC_STRATEGY_LIST_ITEMS
            {
                return Err("策略停用词或节假日列表数量超限 (最多 256 条)".to_string());
            }
            if cfg.stopwords.iter().any(|w| w.len() > 64)
                || cfg.holiday_dates.iter().any(|d| d.len() > 16)
            {
                return Err("策略列表单项字符串长度超限".to_string());
            }
            if !cfg.seal_drop_ratio_threshold.is_finite()
                || !cfg.seal_min_safe_yuan.is_finite()
            {
                return Err("策略数值阈值必须为有效有限数".to_string());
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

/// Shared Tauri managed application state wrapping `EngineSourceRouter` and bounded IPC limiter.
pub struct AppState {
    pub router: EngineSourceRouter,
    pub admin_ipc_limiter: std::sync::Arc<tokio::sync::Semaphore>,
}

impl AppState {
    pub fn new(router: EngineSourceRouter) -> Self {
        Self {
            router,
            admin_ipc_limiter: std::sync::Arc::new(tokio::sync::Semaphore::new(
                MAX_IPC_CONCURRENT_ADMIN_CALLS,
            )),
        }
    }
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
    window: WebviewWindow,
    state: State<'_, AppState>,
    mode: RunMode,
) -> Result<RouterConnectionState, String> {
    require_main_window(&window)?;
    state
        .router
        .set_run_mode(mode)
        .await
        .map_err(|e| e.to_string())
}

/// Probes a remote `piranha-server`'s Ed25519 identity SHA-256 fingerprint WITHOUT transmitting
/// administrator credentials (`N1`).
#[tauri::command]
pub async fn probe_server_fingerprint(
    window: WebviewWindow,
    state: State<'_, AppState>,
    addr: String,
) -> Result<String, String> {
    require_main_window(&window)?;
    if addr.trim().is_empty() || addr.len() > MAX_IPC_ADDR_LEN {
        return Err("服务端地址无效或长度超限".to_string());
    }
    state
        .router
        .probe_server_fingerprint(&addr)
        .await
        .map_err(|e| e.to_string())
}

/// Connects to a remote `piranha-server` over encrypted `PRNH` binary TCP.
#[tauri::command]
pub async fn connect_cloud(
    window: WebviewWindow,
    state: State<'_, AppState>,
    config: CloudConnectionConfig,
) -> Result<RouterConnectionState, String> {
    require_main_window(&window)?;
    if config.addr.len() > MAX_IPC_ADDR_LEN
        || config.username.len() > MAX_IPC_USERNAME_LEN
        || config.password.len() > MAX_IPC_PASSWORD_LEN
        || config.device_name.len() > MAX_IPC_DEVICE_LEN
    {
        return Err("连接参数字段长度超限".to_string());
    }
    state
        .router
        .connect_cloud(config)
        .await
        .map_err(|e| e.to_string())
}

/// Disconnects from the remote `piranha-server` and disables startup auto-reconnect while
/// preserving non-secret form fields and keychain credentials.
#[tauri::command]
pub async fn disconnect_cloud(
    window: WebviewWindow,
    state: State<'_, AppState>,
) -> Result<RouterConnectionState, String> {
    require_main_window(&window)?;
    state
        .router
        .disconnect_cloud()
        .await
        .map_err(|e| e.to_string())
}

/// Returns non-secret saved cloud connection fields plus whether a saved password exists
/// in the OS credential store (never returns the password).
#[tauri::command]
pub async fn get_saved_cloud_config(
    window: WebviewWindow,
    state: State<'_, AppState>,
) -> Result<Option<SavedCloudConfig>, String> {
    require_main_window(&window)?;
    state
        .router
        .get_saved_cloud_config()
        .await
        .map_err(|e| e.to_string())
}

/// Deletes saved cloud connection fields (`cloud_saved_config`, `cloud_auto_connect`) and
/// removes the stored password from the OS credential store.
#[tauri::command]
pub async fn forget_saved_cloud_config(
    window: WebviewWindow,
    state: State<'_, AppState>,
) -> Result<(), String> {
    require_main_window(&window)?;
    state
        .router
        .forget_saved_cloud_config()
        .await
        .map_err(|e| e.to_string())
}

/// Updates cloud radar push filtering (`filter_st` and `velocity_window_secs`).
#[tauri::command]
pub async fn update_radar_subscription(
    window: WebviewWindow,
    state: State<'_, AppState>,
    filter_st: bool,
    velocity_window_secs: u16,
) -> Result<(), String> {
    require_main_window(&window)?;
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
    if code.len() > 16 {
        return Err("股票代码参数长度超限".to_string());
    }
    state
        .router
        .inspect_stock(&code)
        .await
        .map_err(|e| e.to_string())
}

/// Lists available archived trading days in the Time-Machine store.
#[tauri::command]
pub async fn query_time_machine_days(
    window: WebviewWindow,
    state: State<'_, AppState>,
) -> Result<Vec<ReplayDaySummary>, String> {
    require_main_window(&window)?;
    state
        .router
        .query_time_machine_days()
        .await
        .map_err(|e| e.to_string())
}

/// Queries a historical `RadarFrame` at or immediately preceding `ts_ms` / `time_hhmmss`.
#[tauri::command]
pub async fn query_time_machine_frame(
    window: WebviewWindow,
    state: State<'_, AppState>,
    trading_date: String,
    ts_ms: Option<i64>,
    time_hhmmss: Option<String>,
) -> Result<Option<RadarFrame>, String> {
    require_main_window(&window)?;
    let hhmmss = time_hhmmss.unwrap_or_default();
    if trading_date.len() > 16 || hhmmss.len() > 16 {
        return Err("时光机日期/时间参数长度超限".to_string());
    }
    state
        .router
        .query_time_machine_frame(&trading_date, ts_ms, &hhmmss)
        .await
        .map_err(|e| e.to_string())
}

/// Executes an administrative RPC command on the active engine (Cloud or embedded Local).
#[tauri::command]
pub async fn execute_admin_command(
    window: WebviewWindow,
    state: State<'_, AppState>,
    command: AdminCommand,
) -> Result<AdminResponse, String> {
    require_main_window(&window)?;
    validate_admin_command_bounds(&command)?;
    let _ipc_permit = state
        .admin_ipc_limiter
        .clone()
        .try_acquire_owned()
        .map_err(|_| "管理指令并发请求已达上限，请稍候重试".to_string())?;
    state
        .router
        .execute_admin_command(command)
        .await
        .map_err(|e| e.to_string())
}

/// Uploads the client's locally collected residential-IP static stock dictionary to the cloud node.
#[tauri::command]
pub async fn sync_local_dict_to_cloud(
    window: WebviewWindow,
    state: State<'_, AppState>,
) -> Result<StaticDictSyncResult, String> {
    require_main_window(&window)?;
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
    if code.len() > 16 {
        return Err("股票代码参数长度超限".to_string());
    }
    dispatch_stock_linkage(&code, target).map_err(|e| e.to_string())
}

/// Opens (or focuses if already open) the frameless Always-on-Top `MiniHud` secondary window.
///
/// Must be `async` so Tauri v2 does not deadlock WebView2 window creation on Windows.
#[tauri::command]
pub async fn open_mini_hud(window: WebviewWindow, app: AppHandle) -> Result<(), String> {
    require_main_window(&window)?;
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
    .background_color(tauri::window::Color(0x0A, 0x0C, 0x0F, 0xFF))
    .build()
    .map_err(|e| e.to_string())?;

    Ok(())
}

/// Closes the `MiniHud` secondary window if currently open.
#[tauri::command]
pub async fn close_mini_hud(app: AppHandle) -> Result<(), String> {
    if let Some(win) = app.get_webview_window(MINI_HUD_WINDOW_LABEL) {
        win.close().map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// Toggles the Always-on-Top pinning state of the `MiniHud` window.
#[tauri::command]
pub async fn set_mini_hud_always_on_top(app: AppHandle, always_on_top: bool) -> Result<(), String> {
    let win = app
        .get_webview_window(MINI_HUD_WINDOW_LABEL)
        .ok_or_else(|| "MiniHUD 悬浮窗尚未打开".to_string())?;
    win.set_always_on_top(always_on_top)
        .map_err(|e| e.to_string())
}
