//! Dual-Mode 3-second Cloud -> Local Auto-Failover `EngineSourceRouter`.
//!
//! Orchestrates seamless switching across:
//! - `RunMode::CloudPreferred`: streams from `piranha-server` (`CloudConnected`) while keeping
//!   the embedded `CoreEngineRuntime` dormant (`ForceSleep`), automatically waking the embedded
//!   local engine (`<= 500ms`) upon TCP disconnect or `>= 3000ms` heartbeat timeout
//!   (`LocalFailoverActive`), and probing cloud every `10s` for automatic failback.
//! - `RunMode::LocalOnly`: runs strictly on embedded `CoreEngineRuntime` (`LocalStandalone`).
//! - `RunMode::CloudOnly`: runs strictly against `piranha-server` without local fallback.

use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, RwLock, RwLockReadGuard, RwLockWriteGuard};
use std::time::Duration;

use piranha_core::{shanghai_ts_ms, CoreEngineRuntime, CoreStorage, ProviderCoordinator};
use piranha_proto::{
    AdminCommand, AdminResponse, EngineSourceBadge, EngineWorkMode, RadarFrame, ReplayDaySummary,
    RunMode, StockInspectorDetail,
};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::sync::{broadcast, mpsc, oneshot, watch};

use crate::cloud_client::{
    now_epoch_ms, CloudClient, CloudClientError, CloudClientOptions, CloudConnectionConfig,
};
use crate::credential_store::{
    cloud_account_key, CredentialStore, KeyringCredentialStore, CREDENTIAL_SERVICE,
};

/// SQLite KV key storing non-secret cloud connection fields as JSON (no password).
pub const KV_CLOUD_SAVED_CONFIG: &str = "cloud_saved_config";

/// SQLite KV key controlling whether startup auto-connects (`"1"`) or stays manual (`"0"`).
pub const KV_CLOUD_AUTO_CONNECT: &str = "cloud_auto_connect";

/// Non-fatal UI warning surfaced when OS credential store persistence fails.
pub const KEYCHAIN_WRITE_WARNING: &str = "密码未能保存到系统钥匙串，下次需重新输入";

/// Default heartbeat watchdog timeout before CloudPreferred automatically fails over (`3000ms`).
pub const DEFAULT_FAILOVER_TIMEOUT_MS: u64 = 3_000;

/// Default client heartbeat ping cadence (`1000ms`).
pub const DEFAULT_PING_INTERVAL_MS: u64 = 1_000;

/// Default background cloud failback probe cadence during local failover (`10s`).
pub const DEFAULT_FAILBACK_PROBE_INTERVAL_MS: u64 = 10_000;

/// Unified frame broadcast capacity exposed to UI / IPC / MiniHUD subscribers.
const UNIFIED_FRAME_BROADCAST_CAP: usize = 128;

/// Watchdog check interval for sub-second failover responsiveness.
const WATCHDOG_TICK_MS: u64 = 150;

/// Configuration for `EngineSourceRouter`.
#[derive(Debug, Clone)]
pub struct RouterConfig {
    pub initial_mode: RunMode,
    pub failover_timeout_ms: u64,
    pub ping_interval_ms: u64,
    pub failback_probe_interval_ms: u64,
    pub connect_timeout_ms: u64,
    pub rpc_timeout_ms: u64,
    pub filter_st: bool,
    pub velocity_window_secs: u16,
}

impl Default for RouterConfig {
    fn default() -> Self {
        Self {
            initial_mode: RunMode::CloudPreferred,
            failover_timeout_ms: DEFAULT_FAILOVER_TIMEOUT_MS,
            ping_interval_ms: DEFAULT_PING_INTERVAL_MS,
            failback_probe_interval_ms: DEFAULT_FAILBACK_PROBE_INTERVAL_MS,
            connect_timeout_ms: 3_000,
            rpc_timeout_ms: 8_000,
            filter_st: true,
            velocity_window_secs: 60,
        }
    }
}

impl RouterConfig {
    fn client_options(&self) -> CloudClientOptions {
        CloudClientOptions {
            connect_timeout: Duration::from_millis(self.connect_timeout_ms.max(200)),
            handshake_timeout: Duration::from_millis(self.connect_timeout_ms.max(2_000)),
            rpc_timeout: Duration::from_millis(self.rpc_timeout_ms.max(500)),
            ping_interval: Duration::from_millis(self.ping_interval_ms.max(50)),
        }
    }
}

/// Non-secret cloud connection configuration persisted in SQLite KV (`cloud_saved_config`).
/// Never contains a password.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PersistedCloudConfig {
    pub addr: String,
    pub username: String,
    pub device_name: String,
    #[serde(default)]
    pub expected_server_fingerprint: Option<String>,
}

/// Sanitized saved cloud configuration returned to the frontend (`get_saved_cloud_config`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SavedCloudConfig {
    pub addr: String,
    pub username: String,
    pub device_name: String,
    pub has_saved_password: bool,
    pub auto_connect: bool,
}

/// Real-time dual-mode routing and connection telemetry emitted over `"engine://status"`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RouterConnectionState {
    pub run_mode: RunMode,
    pub source_badge: EngineSourceBadge,
    pub cloud_configured: bool,
    pub cloud_addr: Option<String>,
    pub cloud_node_name: Option<String>,
    pub cloud_server_fingerprint: Option<String>,
    pub cloud_latency_ms: Option<u32>,
    pub local_engine_active: bool,
    pub last_error: Option<String>,
    #[serde(default)]
    pub credential_warning: Option<String>,
}

/// Result returned when uploading local residential-IP static stock dictionary to cloud.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct StaticDictSyncResult {
    pub accepted_count: u32,
    pub message: String,
}

/// Typed errors returned by `EngineSourceRouter` operations.
#[derive(Debug, Error)]
pub enum RouterError {
    #[error("本地数据库初始化失败: {0}")]
    StorageInit(String),

    #[error("云端客户端错误: {0}")]
    Cloud(#[from] CloudClientError),

    #[error("当前为仅云端模式且未连接到云端节点")]
    CloudDisconnected,

    #[error("本地数据查询或读取失败: {0}")]
    LocalOperation(String),

    #[error("本地信任指纹库读写异常（已拒绝降级放行）: {0}")]
    TrustStoreFailed(String),

    #[error("连接尝试已被更新的模式切换或主动断开操作取消")]
    StaleConnectionAttempt,

    #[error("云端管理变更指令执行结果未知（连接中断或超时），已中止回退本地执行以防误改本地库: {0}")]
    CloudMutationOutcomeUnknown(String),

    #[error("路由器后台调度协程已停止")]
    RouterStopped,
}

enum SupervisorAction {
    SetRunMode {
        mode: RunMode,
        reply: oneshot::Sender<RouterConnectionState>,
    },
    InstallCloud {
        attempt_gen: u64,
        config: CloudConnectionConfig,
        client: CloudClient,
        reply: oneshot::Sender<Result<RouterConnectionState, RouterError>>,
    },
    DisconnectCloud {
        reply: oneshot::Sender<RouterConnectionState>,
    },
    UpdateSubscription {
        filter_st: bool,
        velocity_window_secs: u16,
    },
    StartupAutoConnectFailed {
        reason: String,
    },
    Shutdown,
}

struct RouterShared {
    config: RouterConfig,
    local_runtime: CoreEngineRuntime,
    credential_store: Arc<dyn CredentialStore>,
    active_cloud: RwLock<Option<CloudClient>>,
    saved_cloud_config: RwLock<Option<CloudConnectionConfig>>,
    local_preferred_work_mode: RwLock<EngineWorkMode>,
    local_active_flag: Arc<AtomicBool>,
    /// Monotonically incremented on every disconnect, mode switch, or shutdown (`N2`).
    conn_generation: Arc<AtomicU64>,
    frame_tx: broadcast::Sender<RadarFrame>,
    latest_tx: watch::Sender<Option<RadarFrame>>,
    latest_rx: watch::Receiver<Option<RadarFrame>>,
    status_tx: watch::Sender<RouterConnectionState>,
    status_rx: watch::Receiver<RouterConnectionState>,
    action_tx: mpsc::Sender<SupervisorAction>,
}

impl RouterShared {
    fn read_cloud(&self) -> RwLockReadGuard<'_, Option<CloudClient>> {
        match self.active_cloud.read() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        }
    }

    fn write_cloud(&self) -> RwLockWriteGuard<'_, Option<CloudClient>> {
        match self.active_cloud.write() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        }
    }

    fn write_saved_config(&self) -> RwLockWriteGuard<'_, Option<CloudConnectionConfig>> {
        match self.saved_cloud_config.write() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        }
    }

    fn read_local_work_mode(&self) -> EngineWorkMode {
        match self.local_preferred_work_mode.read() {
            Ok(g) => *g,
            Err(p) => *p.into_inner(),
        }
    }

    fn set_local_work_mode(&self, mode: EngineWorkMode) {
        let mut g = match self.local_preferred_work_mode.write() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        *g = mode;
    }

    fn current_cloud(&self) -> Option<CloudClient> {
        self.read_cloud().clone().filter(|c| c.is_connected())
    }
}

/// Thread-safe dual-mode Cloud <-> Local auto-failover router powering the desktop host.
#[derive(Clone)]
pub struct EngineSourceRouter {
    inner: Arc<RouterShared>,
}

impl EngineSourceRouter {
    /// Initializes an `EngineSourceRouter` backed by SQLite at `db_path` (or `":memory:"`)
    /// with default live upstream market data providers and OS keyring credential store.
    pub fn open<P: AsRef<Path>>(db_path: P, config: RouterConfig) -> Result<Self, RouterError> {
        Self::open_with_credential_store(db_path, config, Arc::new(KeyringCredentialStore))
    }

    /// Initializes an `EngineSourceRouter` backed by SQLite at `db_path` with a custom
    /// `CredentialStore` implementation.
    pub fn open_with_credential_store<P: AsRef<Path>>(
        db_path: P,
        config: RouterConfig,
        credential_store: Arc<dyn CredentialStore>,
    ) -> Result<Self, RouterError> {
        let storage =
            Arc::new(CoreStorage::open(db_path).map_err(|e| RouterError::StorageInit(e.to_string()))?);
        let coordinator = Arc::new(ProviderCoordinator::new());
        let initial_badge = initial_badge_for_mode(config.initial_mode);
        let local_runtime =
            CoreEngineRuntime::initialize_from_storage(storage, coordinator, initial_badge)
                .map_err(|e| RouterError::StorageInit(e.to_string()))?;
        Ok(Self::with_local_runtime_and_credential_store(
            local_runtime,
            config,
            credential_store,
        ))
    }

    /// Initializes an `EngineSourceRouter` wrapping a pre-built embedded `CoreEngineRuntime`
    /// (ideal for deterministic offline tests with `:memory:` SQLite and mock providers).
    pub fn with_local_runtime(local_runtime: CoreEngineRuntime, config: RouterConfig) -> Self {
        Self::with_local_runtime_and_credential_store(
            local_runtime,
            config,
            Arc::new(KeyringCredentialStore),
        )
    }

    /// Initializes an `EngineSourceRouter` wrapping a pre-built `CoreEngineRuntime` and
    /// explicit `CredentialStore` (enables deterministic offline tests without touching OS keyring).
    pub fn with_local_runtime_and_credential_store(
        local_runtime: CoreEngineRuntime,
        config: RouterConfig,
        credential_store: Arc<dyn CredentialStore>,
    ) -> Self {
        let (frame_tx, _) = broadcast::channel(UNIFIED_FRAME_BROADCAST_CAP);
        let (latest_tx, latest_rx) = watch::channel(None);
        let initial_badge = initial_badge_for_mode(config.initial_mode);
        let initial_local_active = config.initial_mode == RunMode::LocalOnly;
        let initial_state = RouterConnectionState {
            run_mode: config.initial_mode,
            source_badge: initial_badge,
            cloud_configured: false,
            cloud_addr: None,
            cloud_node_name: None,
            cloud_server_fingerprint: None,
            cloud_latency_ms: None,
            local_engine_active: initial_local_active,
            last_error: None,
            credential_warning: None,
        };
        let (status_tx, status_rx) = watch::channel(initial_state);
        let (action_tx, action_rx) = mpsc::channel(64);
        let local_active_flag = Arc::new(AtomicBool::new(false));

        let inner = Arc::new(RouterShared {
            config,
            local_runtime,
            credential_store,
            active_cloud: RwLock::new(None),
            saved_cloud_config: RwLock::new(None),
            local_preferred_work_mode: RwLock::new(EngineWorkMode::Auto),
            local_active_flag,
            conn_generation: Arc::new(AtomicU64::new(1)),
            frame_tx,
            latest_tx,
            latest_rx,
            status_tx,
            status_rx,
            action_tx,
        });

        let (local_wake_tx, local_wake_rx) = watch::channel(false);
        let (local_shutdown_tx, local_shutdown_rx) = watch::channel(false);

        tokio::spawn(run_local_engine_driver(
            inner.local_runtime.clone(),
            inner.local_active_flag.clone(),
            local_wake_rx,
            local_shutdown_rx,
        ));

        tokio::spawn(run_supervisor_task(
            inner.clone(),
            action_rx,
            local_wake_tx,
            local_shutdown_tx,
        ));

        let router = Self { inner };
        router.maybe_spawn_startup_auto_connect();
        router
    }

    fn maybe_spawn_startup_auto_connect(&self) {
        if self.inner.config.initial_mode == RunMode::LocalOnly {
            return;
        }
        let storage = self.inner.local_runtime.storage();
        let Ok(Some(auto_flag)) = storage.get_kv(KV_CLOUD_AUTO_CONNECT) else {
            return;
        };
        if auto_flag.trim() != "1" {
            return;
        }
        let Ok(Some(raw_cfg)) = storage.get_kv(KV_CLOUD_SAVED_CONFIG) else {
            return;
        };
        let Ok(saved) = serde_json::from_str::<PersistedCloudConfig>(&raw_cfg) else {
            return;
        };
        let canonical_addr = canonical_endpoint_addr(&saved.addr);
        let trimmed_user = saved.username.trim().to_string();
        if canonical_addr.is_empty() || trimmed_user.is_empty() {
            return;
        }

        let router = self.clone();
        tokio::spawn(async move {
            if router.connection_state().run_mode == RunMode::LocalOnly {
                return;
            }
            let Ok(Some(password)) = router
                .load_cloud_password(&canonical_addr, &trimmed_user)
                .await
            else {
                return;
            };
            if password.is_empty() {
                return;
            }
            let cfg = CloudConnectionConfig {
                addr: canonical_addr,
                username: trimmed_user,
                password,
                device_name: saved.device_name,
                expected_server_fingerprint: saved.expected_server_fingerprint,
            };
            if let Err(err) = router.connect_cloud(cfg).await {
                if !matches!(err, RouterError::StaleConnectionAttempt) {
                    let _ = router
                        .inner
                        .action_tx
                        .send(SupervisorAction::StartupAutoConnectFailed {
                            reason: err.to_string(),
                        })
                        .await;
                }
            }
        });
    }

    async fn load_cloud_password(
        &self,
        canonical_addr: &str,
        username: &str,
    ) -> Result<Option<String>, String> {
        let store = self.inner.credential_store.clone();
        let account = cloud_account_key(canonical_addr, username);
        tokio::task::spawn_blocking(move || store.get(CREDENTIAL_SERVICE, &account))
            .await
            .map_err(|e| e.to_string())?
    }

    async fn save_cloud_password(
        &self,
        canonical_addr: &str,
        username: &str,
        password: &str,
    ) -> Result<(), String> {
        let store = self.inner.credential_store.clone();
        let account = cloud_account_key(canonical_addr, username);
        let secret = password.to_string();
        tokio::task::spawn_blocking(move || store.set(CREDENTIAL_SERVICE, &account, &secret))
            .await
            .map_err(|e| e.to_string())?
    }

    async fn delete_cloud_password(
        &self,
        canonical_addr: &str,
        username: &str,
    ) -> Result<(), String> {
        let store = self.inner.credential_store.clone();
        let account = cloud_account_key(canonical_addr, username);
        tokio::task::spawn_blocking(move || store.delete(CREDENTIAL_SERVICE, &account))
            .await
            .map_err(|e| e.to_string())?
    }

    /// Returns the most recent `RadarFrame` from whichever source is currently active.
    pub fn latest_frame(&self) -> Option<RadarFrame> {
        self.inner.latest_rx.borrow().clone()
    }

    /// Subscribes to the unified `RadarFrame` broadcast stream (uninterrupted across failover/failback).
    pub fn subscribe_frames(&self) -> broadcast::Receiver<RadarFrame> {
        self.inner.frame_tx.subscribe()
    }

    /// Subscribes to `RouterConnectionState` changes for real-time status badge rendering.
    pub fn subscribe_status(&self) -> watch::Receiver<RouterConnectionState> {
        self.inner.status_rx.clone()
    }

    /// Returns a snapshot of the current dual-mode connection state.
    pub fn connection_state(&self) -> RouterConnectionState {
        self.inner.status_rx.borrow().clone()
    }

    /// Returns a reference to the embedded local `CoreEngineRuntime` (for diagnostics/tests).
    pub fn local_runtime(&self) -> &CoreEngineRuntime {
        &self.inner.local_runtime
    }

    /// Switches execution mode (`CloudPreferred` / `LocalOnly` / `CloudOnly`) atomically.
    pub async fn set_run_mode(&self, mode: RunMode) -> Result<RouterConnectionState, RouterError> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.inner
            .action_tx
            .send(SupervisorAction::SetRunMode {
                mode,
                reply: reply_tx,
            })
            .await
            .map_err(|_| RouterError::RouterStopped)?;
        reply_rx.await.map_err(|_| RouterError::RouterStopped)
    }

    /// Probes a remote `piranha-server`'s authenticated Ed25519 identity SHA-256 fingerprint
    /// WITHOUT transmitting any administrator credentials (`N1`).
    pub async fn probe_server_fingerprint(&self, addr: &str) -> Result<String, RouterError> {
        let fp =
            CloudClient::probe_server_fingerprint(addr, self.inner.config.client_options()).await?;
        Ok(fp)
    }

    /// Connects to a remote `piranha-server` via authenticated encrypted `PRNH` binary TCP,
    /// enforcing explicit or previously pinned Ed25519 server identity BEFORE sending `Login`
    /// credentials (`N1`), failing closed on trust-store read/write errors, tagging the attempt
    /// with a monotonic connection generation (`N2`), and updating routing state.
    pub async fn connect_cloud(
        &self,
        mut config: CloudConnectionConfig,
    ) -> Result<RouterConnectionState, RouterError> {
        let canonical_addr = canonical_endpoint_addr(&config.addr);
        if canonical_addr.is_empty() {
            return Err(RouterError::Cloud(CloudClientError::InvalidConfig(
                "云端服务器地址不能为空".to_string(),
            )));
        }
        config.addr = canonical_addr.clone();
        config.username = config.username.trim().to_string();
        if config.password.is_empty() && !config.username.is_empty() {
            if let Ok(Some(saved_pw)) = self
                .load_cloud_password(&canonical_addr, &config.username)
                .await
            {
                if !saved_pw.is_empty() {
                    config.password = saved_pw;
                }
            }
        }
        let tofu_key = format!("tofu_server_fp:{canonical_addr}");
        // F2: Advance monotonic connection generation on EVERY new direct connect attempt so
        // overlapping connect A vs connect B or stale failback probes can NEVER share an epoch!
        let attempt_gen = self.inner.conn_generation.fetch_add(1, Ordering::SeqCst) + 1;

        // N1 Fail-Closed Trust-Store Lookup: propagate storage read errors instead of ignoring them!
        let has_explicit_fp = config
            .expected_server_fingerprint
            .as_deref()
            .map(str::trim)
            .is_some_and(|s| !s.is_empty());
        if !has_explicit_fp {
            let stored_pin = self
                .inner
                .local_runtime
                .storage()
                .get_kv(&tofu_key)
                .map_err(|e| RouterError::TrustStoreFailed(e.to_string()))?;
            if let Some(pinned_fp) = stored_pin {
                if !pinned_fp.trim().is_empty() {
                    config.expected_server_fingerprint = Some(pinned_fp);
                }
            }
        }

        // If `expected_server_fingerprint` is still None (first-ever connection with no out-of-band
        // pin), `CloudClient::connect_with_options` performs the handshake ONLY, closes TCP BEFORE
        // sending Login credentials, and returns `UnpinnedServerIdentity { observed_fingerprint }`.
        let client =
            CloudClient::connect_with_options(config.clone(), self.inner.config.client_options())
                .await?;
        let verified_fp = client.session_info().server_fingerprint.clone();

        // N2: If a disconnect or mode change occurred while connecting, abort BEFORE persisting pin!
        if attempt_gen != self.inner.conn_generation.load(Ordering::SeqCst) {
            client.disconnect();
            return Err(RouterError::StaleConnectionAttempt);
        }

        // N1 Fail-Closed Pin Persistence: if persisting the verified pin fails, disconnect & fail!
        if let Err(err) = self
            .inner
            .local_runtime
            .storage()
            .set_kv(&tofu_key, &verified_fp)
        {
            client.disconnect();
            return Err(RouterError::TrustStoreFailed(err.to_string()));
        }
        // Pin the verified fingerprint onto saved config so automatic failback probes enforce it!
        config.expected_server_fingerprint = Some(verified_fp);

        let (reply_tx, reply_rx) = oneshot::channel();
        self.inner
            .action_tx
            .send(SupervisorAction::InstallCloud {
                attempt_gen,
                config: config.clone(),
                client,
                reply: reply_tx,
            })
            .await
            .map_err(|_| RouterError::RouterStopped)?;
        let mut snapshot = reply_rx.await.map_err(|_| RouterError::RouterStopped)??;

        if attempt_gen == self.inner.conn_generation.load(Ordering::SeqCst)
            && self
                .save_cloud_password(&config.addr, &config.username, &config.password)
                .await
                .is_err()
        {
            snapshot.credential_warning = Some(KEYCHAIN_WRITE_WARNING.to_string());
        }

        Ok(snapshot)
    }

    /// Reads non-secret persisted cloud connection configuration (`cloud_saved_config` and
    /// `cloud_auto_connect`) plus whether a password exists in the OS credential store.
    /// Never returns the password itself.
    pub async fn get_saved_cloud_config(&self) -> Result<Option<SavedCloudConfig>, RouterError> {
        let storage = self.inner.local_runtime.storage();
        let raw_cfg = storage
            .get_kv(KV_CLOUD_SAVED_CONFIG)
            .map_err(|e| RouterError::LocalOperation(e.to_string()))?;
        let Some(raw_cfg) = raw_cfg else {
            return Ok(None);
        };
        let Ok(persisted) = serde_json::from_str::<PersistedCloudConfig>(&raw_cfg) else {
            return Ok(None);
        };
        let auto_connect = storage
            .get_kv(KV_CLOUD_AUTO_CONNECT)
            .map_err(|e| RouterError::LocalOperation(e.to_string()))?
            .is_some_and(|v| v.trim() == "1");
        let canonical_addr = canonical_endpoint_addr(&persisted.addr);
        let has_saved_password = if !canonical_addr.is_empty() && !persisted.username.trim().is_empty() {
            matches!(
                self.load_cloud_password(&canonical_addr, &persisted.username)
                    .await,
                Ok(Some(pw)) if !pw.is_empty()
            )
        } else {
            false
        };
        Ok(Some(SavedCloudConfig {
            addr: persisted.addr,
            username: persisted.username,
            device_name: persisted.device_name,
            has_saved_password,
            auto_connect,
        }))
    }

    /// Deletes persisted cloud configuration (`cloud_saved_config`, `cloud_auto_connect`) and
    /// removes the stored password from the OS credential store.
    pub async fn forget_saved_cloud_config(&self) -> Result<(), RouterError> {
        let storage = self.inner.local_runtime.storage();
        let saved_identity = storage
            .get_kv(KV_CLOUD_SAVED_CONFIG)
            .map_err(|e| RouterError::LocalOperation(e.to_string()))?
            .and_then(|raw| serde_json::from_str::<PersistedCloudConfig>(&raw).ok())
            .map(|p| (p.addr, p.username));

        storage
            .delete_kvs(&[KV_CLOUD_SAVED_CONFIG, KV_CLOUD_AUTO_CONNECT])
            .map_err(|e| RouterError::LocalOperation(e.to_string()))?;

        if let Some((addr, username)) = saved_identity {
            let canonical_addr = canonical_endpoint_addr(&addr);
            if !canonical_addr.is_empty() && !username.trim().is_empty() {
                self.delete_cloud_password(&canonical_addr, &username)
                    .await
                    .map_err(RouterError::LocalOperation)?;
            }
        }
        Ok(())
    }

    /// Disconnects the active cloud session and clears saved auto-reconnect credentials.
    pub async fn disconnect_cloud(&self) -> Result<RouterConnectionState, RouterError> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.inner
            .action_tx
            .send(SupervisorAction::DisconnectCloud { reply: reply_tx })
            .await
            .map_err(|_| RouterError::RouterStopped)?;
        reply_rx.await.map_err(|_| RouterError::RouterStopped)
    }

    /// Updates cloud radar push filter (`filter_st`, `velocity_window_secs`).
    pub async fn update_radar_subscription(
        &self,
        filter_st: bool,
        velocity_window_secs: u16,
    ) -> Result<(), RouterError> {
        self.inner
            .action_tx
            .send(SupervisorAction::UpdateSubscription {
                filter_st,
                velocity_window_secs,
            })
            .await
            .map_err(|_| RouterError::RouterStopped)
    }

    /// Queries full `StockInspectorDetail` from the active engine (Cloud when connected, else Local).
    pub async fn inspect_stock(
        &self,
        code: &str,
    ) -> Result<Option<StockInspectorDetail>, RouterError> {
        let mode = self.connection_state().run_mode;
        if let Some(cloud) = self.inner.current_cloud() {
            match cloud.query_inspector(code).await {
                Ok(detail) => return Ok(detail),
                Err(err) if mode == RunMode::CloudOnly => return Err(RouterError::Cloud(err)),
                Err(_) => {}
            }
        } else if mode == RunMode::CloudOnly {
            return Err(RouterError::CloudDisconnected);
        }

        Ok(self.inner.local_runtime.inspect_stock(code))
    }

    /// Lists archived Time-Machine trading days from the active engine.
    pub async fn query_time_machine_days(&self) -> Result<Vec<ReplayDaySummary>, RouterError> {
        let mode = self.connection_state().run_mode;
        if let Some(cloud) = self.inner.current_cloud() {
            match cloud.query_time_machine_days().await {
                Ok(days) => return Ok(days),
                Err(err) if mode == RunMode::CloudOnly => return Err(RouterError::Cloud(err)),
                Err(_) => {}
            }
        } else if mode == RunMode::CloudOnly {
            return Err(RouterError::CloudDisconnected);
        }

        self.inner
            .local_runtime
            .storage()
            .list_replay_days()
            .map_err(|e| RouterError::LocalOperation(e.to_string()))
    }

    /// Queries a historical `RadarFrame` from Time-Machine storage on the active engine.
    pub async fn query_time_machine_frame(
        &self,
        trading_date: &str,
        ts_ms: Option<i64>,
        time_hhmmss: &str,
    ) -> Result<Option<RadarFrame>, RouterError> {
        let mode = self.connection_state().run_mode;
        if let Some(cloud) = self.inner.current_cloud() {
            match cloud
                .query_time_machine_frame(trading_date, ts_ms, time_hhmmss)
                .await
            {
                Ok(frame) => return Ok(frame),
                Err(err) if mode == RunMode::CloudOnly => return Err(RouterError::Cloud(err)),
                Err(_) => {}
            }
        } else if mode == RunMode::CloudOnly {
            return Err(RouterError::CloudDisconnected);
        }

        let Some(target_ts) = resolve_replay_ts_ms(trading_date, time_hhmmss, ts_ms) else {
            return Ok(None);
        };
        Ok(self
            .inner
            .local_runtime
            .query_time_machine(trading_date, target_ts))
    }

    /// Executes an administrative RPC command against the active engine (encrypted TCP when
    /// `CloudConnected`, embedded `CoreEngineRuntime` when local is active).
    ///
    /// N3: Transparent cloud->local fallback is permitted ONLY for read-only queries. Any
    /// mutating admin command whose cloud RPC fails or times out returns an explicit
    /// `CloudMutationOutcomeUnknown` error instead of silently replaying against the local DB!
    pub async fn execute_admin_command(
        &self,
        command: AdminCommand,
    ) -> Result<AdminResponse, RouterError> {
        let state_snap = self.connection_state();
        let mode = state_snap.run_mode;
        if let Some(cloud) = self.inner.current_cloud() {
            match cloud.execute_admin(command.clone()).await {
                Ok(resp) => return Ok(resp),
                Err(err) if mode == RunMode::CloudOnly => return Err(RouterError::Cloud(err)),
                Err(err) if !is_read_only_admin_command(&command) => {
                    return Err(RouterError::CloudMutationOutcomeUnknown(err.to_string()));
                }
                Err(_) => {}
            }
        } else if mode == RunMode::CloudOnly {
            return Err(RouterError::CloudDisconnected);
        } else if mode == RunMode::CloudPreferred
            && state_snap.cloud_configured
            && !is_read_only_admin_command(&command)
        {
            // F3: If a cloud node is configured in CloudPreferred but already disconnected before
            // dispatch, NEVER silently execute a mutating command against local SQLite!
            return Err(RouterError::CloudMutationOutcomeUnknown(
                "云端节点当前已断连，为防止误改本地数据库已拒绝回退执行；如需修改本地引擎请先切换至「仅本地模式」或主动断开云端配置".to_string(),
            ));
        }

        if let AdminCommand::SetEngineWorkMode { mode: work_mode } = command {
            self.inner.set_local_work_mode(work_mode);
        }
        Ok(self
            .inner
            .local_runtime
            .execute_admin_command(command, Vec::new())
            .await)
    }

    /// Uploads the desktop client's locally collected (residential-IP) static stock dictionary
    /// to the connected cloud `piranha-server`.
    pub async fn sync_local_dict_to_cloud(&self) -> Result<StaticDictSyncResult, RouterError> {
        let cloud = self
            .inner
            .current_cloud()
            .ok_or(RouterError::CloudDisconnected)?;

        let (entries, status) = self
            .inner
            .local_runtime
            .storage()
            .load_static_dict()
            .map_err(|e| RouterError::LocalOperation(e.to_string()))?;

        if entries.is_empty() {
            return Err(RouterError::LocalOperation(
                "本地静态基因库为空，无法上传".to_string(),
            ));
        }

        let (accepted_count, message) = cloud
            .upload_static_dict(status.last_sync_date, entries)
            .await?;
        Ok(StaticDictSyncResult {
            accepted_count,
            message,
        })
    }

    /// Gracefully stops the supervisor, disconnects cloud, and shuts down the embedded local driver.
    pub async fn shutdown(&self) {
        let _ = self.inner.action_tx.send(SupervisorAction::Shutdown).await;
    }
}

fn initial_badge_for_mode(mode: RunMode) -> EngineSourceBadge {
    match mode {
        RunMode::LocalOnly => EngineSourceBadge::LocalStandalone,
        RunMode::CloudPreferred => EngineSourceBadge::LocalFailoverActive {
            reason: "待连接云端节点".to_string(),
        },
        RunMode::CloudOnly => EngineSourceBadge::CloudConnected {
            latency_ms: 0,
            node_name: "未连接".to_string(),
        },
    }
}

async fn run_local_engine_driver(
    runtime: CoreEngineRuntime,
    active_flag: Arc<AtomicBool>,
    mut wake_rx: watch::Receiver<bool>,
    mut shutdown_rx: watch::Receiver<bool>,
) {
    let mut ticker = tokio::time::interval(Duration::from_millis(500));
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut tick_counter: u64 = 0;

    loop {
        if *shutdown_rx.borrow() {
            break;
        }
        if !active_flag.load(Ordering::SeqCst) {
            tokio::select! {
                biased;
                changed = shutdown_rx.changed() => {
                    if changed.is_err() || *shutdown_rx.borrow() {
                        break;
                    }
                }
                changed = wake_rx.changed() => {
                    if changed.is_err() {
                        break;
                    }
                }
            }
            continue;
        }

        tokio::select! {
            biased;
            changed = shutdown_rx.changed() => {
                if changed.is_err() || *shutdown_rx.borrow() {
                    break;
                }
            }
            changed = wake_rx.changed() => {
                if changed.is_err() {
                    break;
                }
            }
            _ = ticker.tick() => {
                if active_flag.load(Ordering::SeqCst) {
                    tick_counter = tick_counter.wrapping_add(1);
                    runtime.execute_background_tick(tick_counter, now_epoch_ms()).await;
                }
            }
        }
    }

    runtime.shutdown();
}

struct SupervisorState {
    run_mode: RunMode,
    filter_st: bool,
    velocity_window_secs: u16,
    cloud: Option<CloudClient>,
    cloud_frames: Option<broadcast::Receiver<RadarFrame>>,
    cloud_disconnect: Option<watch::Receiver<Option<String>>>,
    cloud_config: Option<CloudConnectionConfig>,
    local_active: bool,
    local_badge: EngineSourceBadge,
    probe_in_flight: bool,
    last_error: Option<String>,
}

#[inline]
fn canonical_endpoint_addr(raw: &str) -> String {
    raw.trim().to_ascii_lowercase()
}

#[inline]
fn is_read_only_admin_command(cmd: &AdminCommand) -> bool {
    matches!(
        cmd,
        AdminCommand::GetOverview | AdminCommand::ExportReplayDay { .. }
    )
}

async fn run_supervisor_task(
    shared: Arc<RouterShared>,
    mut action_rx: mpsc::Receiver<SupervisorAction>,
    local_wake_tx: watch::Sender<bool>,
    local_shutdown_tx: watch::Sender<bool>,
) {
    let mut local_frames = shared.local_runtime.subscribe_frames();
    let (probe_tx, mut probe_rx) = mpsc::channel::<(u64, Result<CloudClient, String>)>(4);

    let mut st = SupervisorState {
        run_mode: shared.config.initial_mode,
        filter_st: shared.config.filter_st,
        velocity_window_secs: shared.config.velocity_window_secs,
        cloud: None,
        cloud_frames: None,
        cloud_disconnect: None,
        cloud_config: None,
        local_active: false,
        local_badge: initial_badge_for_mode(shared.config.initial_mode),
        probe_in_flight: false,
        last_error: None,
    };

    // Ensure embedded local engine starts in the right power state for `initial_mode`.
    match st.run_mode {
        RunMode::LocalOnly => {
            activate_local(&shared, &mut st, &local_wake_tx, EngineSourceBadge::LocalStandalone)
                .await;
        }
        RunMode::CloudPreferred | RunMode::CloudOnly => {
            deactivate_local(&shared, &mut st, &local_wake_tx).await;
        }
    }
    publish_status(&shared, &st);

    let mut watchdog_ticker = tokio::time::interval(Duration::from_millis(WATCHDOG_TICK_MS));
    watchdog_ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    let probe_interval_ms = shared.config.failback_probe_interval_ms.max(250);
    let mut failback_ticker = tokio::time::interval(Duration::from_millis(probe_interval_ms));
    failback_ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    // Skip immediate zero-delay probe tick at t=0.
    failback_ticker.tick().await;

    loop {
        tokio::select! {
            biased;

            maybe_action = action_rx.recv() => {
                let Some(action) = maybe_action else {
                    break;
                };
                match action {
                    SupervisorAction::Shutdown => {
                        shared.conn_generation.fetch_add(1, Ordering::SeqCst);
                        clear_cloud_client(&shared, &mut st);
                        deactivate_local(&shared, &mut st, &local_wake_tx).await;
                        break;
                    }
                    SupervisorAction::SetRunMode { mode, reply } => {
                        shared.conn_generation.fetch_add(1, Ordering::SeqCst);
                        st.run_mode = mode;
                        st.last_error = None;
                        match mode {
                            RunMode::LocalOnly => {
                                clear_cloud_client(&shared, &mut st);
                                activate_local(
                                    &shared,
                                    &mut st,
                                    &local_wake_tx,
                                    EngineSourceBadge::LocalStandalone,
                                ).await;
                            }
                            RunMode::CloudPreferred => {
                                if st.cloud.as_ref().is_some_and(CloudClient::is_connected) {
                                    deactivate_local(&shared, &mut st, &local_wake_tx).await;
                                } else {
                                    let reason = if st.cloud_config.is_some() {
                                        "云端尚未重连，本地引擎暂代运行".to_string()
                                    } else {
                                        "尚未配置云端节点，本地引擎接管运行".to_string()
                                    };
                                    activate_local(
                                        &shared,
                                        &mut st,
                                        &local_wake_tx,
                                        EngineSourceBadge::LocalFailoverActive { reason },
                                    ).await;
                                }
                            }
                            RunMode::CloudOnly => {
                                deactivate_local(&shared, &mut st, &local_wake_tx).await;
                                if !st.cloud.as_ref().is_some_and(CloudClient::is_connected) {
                                    st.last_error = Some("仅云端模式：等待云端连接".to_string());
                                }
                            }
                        }
                        let snapshot = publish_status(&shared, &st);
                        let _ = reply.send(snapshot);
                    }
                    SupervisorAction::InstallCloud {
                        attempt_gen,
                        config,
                        client,
                        reply,
                    } => {
                        // N2: Discard stale connect completion if disconnect / mode change occurred!
                        if attempt_gen != shared.conn_generation.load(Ordering::SeqCst) {
                            client.disconnect();
                            let _ = reply.send(Err(RouterError::StaleConnectionAttempt));
                            continue;
                        }
                        if st.run_mode == RunMode::LocalOnly {
                            st.run_mode = RunMode::CloudPreferred;
                        }
                        st.cloud_config = Some(config.clone());
                        *shared.write_saved_config() = Some(config.clone());
                        let persisted = PersistedCloudConfig {
                            addr: config.addr.clone(),
                            username: config.username.clone(),
                            device_name: if config.device_name.trim().is_empty() {
                                "Piranha-Desktop".to_string()
                            } else {
                                config.device_name.trim().to_string()
                            },
                            expected_server_fingerprint: config.expected_server_fingerprint.clone(),
                        };
                        if let Ok(json) = serde_json::to_string(&persisted) {
                            let _ = shared.local_runtime.storage().set_kvs(&[
                                (KV_CLOUD_SAVED_CONFIG, &json),
                                (KV_CLOUD_AUTO_CONNECT, "1"),
                            ]);
                        }
                        install_active_cloud(&shared, &mut st, &local_wake_tx, client).await;
                        let snapshot = publish_status(&shared, &st);
                        let _ = reply.send(Ok(snapshot));
                    }
                    SupervisorAction::DisconnectCloud { reply } => {
                        shared.conn_generation.fetch_add(1, Ordering::SeqCst);
                        st.cloud_config = None;
                        *shared.write_saved_config() = None;
                        let _ = shared
                            .local_runtime
                            .storage()
                            .set_kv(KV_CLOUD_AUTO_CONNECT, "0");
                        clear_cloud_client(&shared, &mut st);
                        st.last_error = None;
                        match st.run_mode {
                            RunMode::CloudPreferred => {
                                activate_local(
                                    &shared,
                                    &mut st,
                                    &local_wake_tx,
                                    EngineSourceBadge::LocalFailoverActive {
                                        reason: "已主动断开云端，切换本地引擎".to_string(),
                                    },
                                ).await;
                            }
                            RunMode::LocalOnly => {
                                activate_local(
                                    &shared,
                                    &mut st,
                                    &local_wake_tx,
                                    EngineSourceBadge::LocalStandalone,
                                ).await;
                            }
                            RunMode::CloudOnly => {
                                deactivate_local(&shared, &mut st, &local_wake_tx).await;
                            }
                        }
                        let snapshot = publish_status(&shared, &st);
                        let _ = reply.send(snapshot);
                    }
                    SupervisorAction::UpdateSubscription { filter_st, velocity_window_secs } => {
                        st.filter_st = filter_st;
                        st.velocity_window_secs = velocity_window_secs;
                        if let Some(cloud) = st.cloud.as_ref() {
                            let _ = cloud.subscribe_radar(filter_st, velocity_window_secs).await;
                        }
                    }
                    SupervisorAction::StartupAutoConnectFailed { reason } => {
                        if st.cloud.is_none() {
                            handle_cloud_failure(&shared, &mut st, &local_wake_tx, reason).await;
                        }
                    }
                }
            }

            maybe_probe = probe_rx.recv() => {
                st.probe_in_flight = false;
                if let Some((probe_gen, probe_res)) = maybe_probe {
                    let current_gen = shared.conn_generation.load(Ordering::SeqCst);
                    // N2: Ignore & immediately disconnect any stale probe from an older generation
                    // (e.g. user clicked Disconnect or switched to LocalOnly while probe was in flight).
                    let probe_is_valid = probe_gen == current_gen
                        && st.cloud_config.is_some()
                        && st.run_mode != RunMode::LocalOnly
                        && st.cloud.is_none();
                    match probe_res {
                        Ok(new_client) => {
                            if probe_is_valid {
                                install_active_cloud(&shared, &mut st, &local_wake_tx, new_client).await;
                                publish_status(&shared, &st);
                            } else {
                                new_client.disconnect();
                            }
                        }
                        Err(err_msg) => {
                            if probe_is_valid {
                                st.last_error = Some(err_msg);
                                publish_status(&shared, &st);
                            }
                        }
                    }
                }
            }

            disconnect_ev = wait_cloud_disconnect(&mut st.cloud_disconnect), if st.cloud_disconnect.is_some() => {
                let reason = disconnect_ev.unwrap_or_else(|| "云端 TCP 链路中断".to_string());
                handle_cloud_failure(&shared, &mut st, &local_wake_tx, reason).await;
            }

            cloud_frame_res = recv_cloud_frame(&mut st.cloud_frames), if st.cloud_frames.is_some() => {
                match cloud_frame_res {
                    Ok(mut frame) => {
                        if let Some(client) = st.cloud.as_ref() {
                            frame.source_badge = EngineSourceBadge::CloudConnected {
                                latency_ms: client.latency_ms(),
                                node_name: client.session_info().node_name.clone(),
                            };
                        }
                        emit_unified_frame(&shared, frame);
                        publish_status(&shared, &st);
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => {}
                    Err(broadcast::error::RecvError::Closed) => {
                        handle_cloud_failure(
                            &shared,
                            &mut st,
                            &local_wake_tx,
                            "云端行情推送通道已关闭".to_string(),
                        ).await;
                    }
                }
            }

            local_frame_res = local_frames.recv() => {
                match local_frame_res {
                    Ok(mut frame) => {
                        if st.local_active {
                            frame.source_badge = st.local_badge.clone();
                            emit_unified_frame(&shared, frame);
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => {}
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }

            _ = watchdog_ticker.tick() => {
                if let Some(client) = st.cloud.as_ref() {
                    let silent_ms = now_epoch_ms().saturating_sub(client.last_alive_ms());
                    if !client.is_connected() || silent_ms >= shared.config.failover_timeout_ms as i64 {
                        let reason = format!(
                            "云端心跳超时 ({silent_ms}ms >= {}ms)，自动切换本地引擎",
                            shared.config.failover_timeout_ms
                        );
                        handle_cloud_failure(&shared, &mut st, &local_wake_tx, reason).await;
                    }
                }
            }

            _ = failback_ticker.tick() => {
                if st.run_mode != RunMode::LocalOnly
                    && st.cloud.is_none()
                    && !st.probe_in_flight
                {
                    if let Some(cfg) = st.cloud_config.clone() {
                        st.probe_in_flight = true;
                        let probe_gen = shared.conn_generation.load(Ordering::SeqCst);
                        let opts = shared.config.client_options();
                        let tx = probe_tx.clone();
                        tokio::spawn(async move {
                            let res = CloudClient::connect_with_options(cfg, opts)
                                .await
                                .map_err(|e| e.to_string());
                            let _ = tx.send((probe_gen, res)).await;
                        });
                    }
                }
            }
        }
    }

    let _ = local_shutdown_tx.send(true);
}

async fn install_active_cloud(
    shared: &Arc<RouterShared>,
    st: &mut SupervisorState,
    local_wake_tx: &watch::Sender<bool>,
    client: CloudClient,
) {
    clear_cloud_client(shared, st);
    deactivate_local(shared, st, local_wake_tx).await;

    let frames_rx = client.subscribe_radar_frames();
    let disconnect_rx = client.subscribe_disconnect();
    let _ = client
        .subscribe_radar(st.filter_st, st.velocity_window_secs)
        .await;

    *shared.write_cloud() = Some(client.clone());
    st.cloud = Some(client);
    st.cloud_frames = Some(frames_rx);
    st.cloud_disconnect = Some(disconnect_rx);
    st.last_error = None;
}

fn clear_cloud_client(shared: &Arc<RouterShared>, st: &mut SupervisorState) {
    if let Some(old) = st.cloud.take() {
        old.disconnect();
    }
    st.cloud_frames = None;
    st.cloud_disconnect = None;
    *shared.write_cloud() = None;
}

async fn handle_cloud_failure(
    shared: &Arc<RouterShared>,
    st: &mut SupervisorState,
    local_wake_tx: &watch::Sender<bool>,
    reason: String,
) {
    clear_cloud_client(shared, st);
    st.last_error = Some(reason.clone());

    match st.run_mode {
        RunMode::CloudPreferred => {
            activate_local(
                shared,
                st,
                local_wake_tx,
                EngineSourceBadge::LocalFailoverActive { reason },
            )
            .await;
        }
        RunMode::LocalOnly => {
            activate_local(
                shared,
                st,
                local_wake_tx,
                EngineSourceBadge::LocalStandalone,
            )
            .await;
        }
        RunMode::CloudOnly => {
            deactivate_local(shared, st, local_wake_tx).await;
        }
    }
    publish_status(shared, st);
}

async fn activate_local(
    shared: &Arc<RouterShared>,
    st: &mut SupervisorState,
    local_wake_tx: &watch::Sender<bool>,
    badge: EngineSourceBadge,
) {
    let was_active = st.local_active;
    st.local_active = true;
    st.local_badge = badge.clone();
    shared.local_runtime.set_source_badge(badge);

    let desired_mode = match shared.read_local_work_mode() {
        EngineWorkMode::ForceSleep => EngineWorkMode::Auto,
        other => other,
    };
    let _ = shared
        .local_runtime
        .execute_admin_command(
            AdminCommand::SetEngineWorkMode { mode: desired_mode },
            Vec::new(),
        )
        .await;

    shared.local_active_flag.store(true, Ordering::SeqCst);
    let _ = local_wake_tx.send(true);

    // Immediately trigger a cold-start pull in a spawned task so failover delivers a live
    // RadarFrame in <= 500ms without blocking supervisor control messages.
    if !was_active {
        let rt = shared.local_runtime.clone();
        tokio::spawn(async move {
            rt.perform_cold_start_pull().await;
        });
    } else if let Some(mut latest) = shared.local_runtime.latest_frame() {
        latest.source_badge = st.local_badge.clone();
        emit_unified_frame(shared, latest);
    }
}

async fn deactivate_local(
    shared: &Arc<RouterShared>,
    st: &mut SupervisorState,
    local_wake_tx: &watch::Sender<bool>,
) {
    st.local_active = false;
    shared.local_active_flag.store(false, Ordering::SeqCst);
    let _ = local_wake_tx.send(false);
    let _ = shared
        .local_runtime
        .execute_admin_command(
            AdminCommand::SetEngineWorkMode {
                mode: EngineWorkMode::ForceSleep,
            },
            Vec::new(),
        )
        .await;
}

fn emit_unified_frame(shared: &Arc<RouterShared>, frame: RadarFrame) {
    let _ = shared.latest_tx.send(Some(frame.clone()));
    let _ = shared.frame_tx.send(frame);
}

fn publish_status(shared: &Arc<RouterShared>, st: &SupervisorState) -> RouterConnectionState {
    let (source_badge, cloud_node_name, cloud_server_fingerprint, cloud_latency_ms) =
        if let Some(cloud) = st.cloud.as_ref() {
            let lat = cloud.latency_ms();
            let node = cloud.session_info().node_name.clone();
            let fp = cloud.session_info().server_fingerprint.clone();
            (
                EngineSourceBadge::CloudConnected {
                    latency_ms: lat,
                    node_name: node.clone(),
                },
                Some(node),
                Some(fp),
                Some(lat),
            )
        } else if st.local_active {
            (
                st.local_badge.clone(),
                None,
                st.cloud_config
                    .as_ref()
                    .and_then(|c| c.expected_server_fingerprint.clone()),
                None,
            )
        } else {
            (
                EngineSourceBadge::CloudConnected {
                    latency_ms: 0,
                    node_name: "云端未连接".to_string(),
                },
                None,
                st.cloud_config
                    .as_ref()
                    .and_then(|c| c.expected_server_fingerprint.clone()),
                None,
            )
        };

    let state = RouterConnectionState {
        run_mode: st.run_mode,
        source_badge,
        cloud_configured: st.cloud_config.is_some(),
        cloud_addr: st.cloud_config.as_ref().map(|c| c.addr.clone()),
        cloud_node_name,
        cloud_server_fingerprint,
        cloud_latency_ms,
        local_engine_active: st.local_active,
        last_error: st.last_error.clone(),
        credential_warning: None,
    };
    let _ = shared.status_tx.send(state.clone());
    state
}

async fn wait_cloud_disconnect(
    rx_opt: &mut Option<watch::Receiver<Option<String>>>,
) -> Option<String> {
    let Some(rx) = rx_opt.as_mut() else {
        std::future::pending::<()>().await;
        return None;
    };
    if let Some(existing) = rx.borrow().clone() {
        return Some(existing);
    }
    loop {
        if rx.changed().await.is_err() {
            return Some("云端会话已关闭".to_string());
        }
        if let Some(reason) = rx.borrow().clone() {
            return Some(reason);
        }
    }
}

async fn recv_cloud_frame(
    rx_opt: &mut Option<broadcast::Receiver<RadarFrame>>,
) -> Result<RadarFrame, broadcast::error::RecvError> {
    let Some(rx) = rx_opt.as_mut() else {
        std::future::pending::<()>().await;
        return Err(broadcast::error::RecvError::Closed);
    };
    rx.recv().await
}

fn resolve_replay_ts_ms(trading_date: &str, time_hhmmss: &str, ts_ms: Option<i64>) -> Option<i64> {
    if let Some(explicit) = ts_ms {
        return Some(explicit);
    }
    let mut d_parts = trading_date.trim().split('-');
    let year: i32 = d_parts.next()?.parse().ok()?;
    let month: u32 = d_parts.next()?.parse().ok()?;
    let day: u32 = d_parts.next()?.parse().ok()?;
    if d_parts.next().is_some() {
        return None;
    }

    let trimmed = time_hhmmss.trim();
    if trimmed.is_empty() {
        return shanghai_ts_ms(year, month, day, 15, 30, 0, 999);
    }
    let parts: Vec<&str> = trimmed.split(':').collect();
    match parts.len() {
        2 => {
            let h: u32 = parts[0].parse().ok()?;
            let m: u32 = parts[1].parse().ok()?;
            shanghai_ts_ms(year, month, day, h, m, 59, 999)
        }
        3 => {
            let h: u32 = parts[0].parse().ok()?;
            let m: u32 = parts[1].parse().ok()?;
            let s: u32 = parts[2].parse().ok()?;
            shanghai_ts_ms(year, month, day, h, m, s, 999)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::time::Instant;

    use piranha_core::{
        builtin_seed_dictionary, BoxFuture, IntradayPoolMeta, ProviderBackend, ProviderError,
        QuoteBatchResult,
    };
    use piranha_proto::{BoardType, FiveLevelBook, StockTickSnapshot, TelegraphItem};
    use piranha_server::{AuthManager, PiranhaTcpServer, ServerConfig};

    struct FastDeterministicBackend {
        tag: &'static str,
    }

    impl ProviderBackend for FastDeterministicBackend {
        fn probe_tdx_node<'a>(
            &'a self,
            _addr: &'a str,
            _timeout: Duration,
        ) -> BoxFuture<'a, Result<u32, ProviderError>> {
            Box::pin(async { Ok(8) })
        }

        fn probe_provider<'a>(
            &'a self,
            _pid: &'a str,
            _date: &'a str,
            _cookie: Option<&'a str>,
        ) -> BoxFuture<'a, Result<u32, ProviderError>> {
            Box::pin(async { Ok(12) })
        }

        fn fetch_static_dict<'a>(
            &'a self,
            _cookie: Option<&'a str>,
        ) -> BoxFuture<'a, Result<Vec<piranha_proto::StaticStockDictEntry>, ProviderError>> {
            Box::pin(async { Ok(builtin_seed_dictionary()) })
        }

        fn fetch_quotes<'a>(
            &'a self,
            pid: &'a str,
            _addr: &'a str,
            _codes: &'a [String],
            _names: Option<&'a HashMap<String, String>>,
            ts_ms: i64,
        ) -> BoxFuture<'a, Result<QuoteBatchResult, ProviderError>> {
            let tag = self.tag;
            Box::pin(async move {
                let mut book = FiveLevelBook::default();
                book.bid_prices_cents[0] = 1910;
                book.bid_vols_lots[0] = 58_000;
                let tick = StockTickSnapshot {
                    code: "002189".to_string(),
                    name: "中光学".to_string(),
                    board: BoardType::Main10,
                    is_st: false,
                    ts_ms,
                    prev_close_cents: 1736,
                    open_cents: 1780,
                    high_cents: 1910,
                    low_cents: 1775,
                    last_cents: 1910,
                    volume_lots: 120_000,
                    turnover_yuan: 225_000_000.0,
                    vwap_cents: 1875,
                    book,
                };
                Ok(QuoteBatchResult {
                    provider_id: format!("{pid}-{tag}"),
                    ticks: vec![tick],
                    float_caps_yi: HashMap::new(),
                })
            })
        }

        fn fetch_pools<'a>(
            &'a self,
            _pid: &'a str,
            _date: &'a str,
            _cookie: Option<&'a str>,
        ) -> BoxFuture<'a, Result<HashMap<String, IntradayPoolMeta>, ProviderError>> {
            Box::pin(async {
                Ok(HashMap::from([(
                    "002189".to_string(),
                    IntradayPoolMeta {
                        code: "002189".to_string(),
                        continuous_boards: 2,
                        first_seal_time: "09:30:08".to_string(),
                        last_seal_time: "09:30:08".to_string(),
                        open_count: 0,
                        reasons: vec!["兵装重组".to_string(), "汽车光电".to_string()],
                        reason_detail: String::new(),
                        ever_touched_limit_up: true,
                    },
                )]))
            })
        }

        fn fetch_telegraphs<'a>(
            &'a self,
            _pid: &'a str,
        ) -> BoxFuture<'a, Result<Vec<TelegraphItem>, ProviderError>> {
            Box::pin(async { Ok(Vec::new()) })
        }
    }

    fn build_in_memory_runtime(tag: &'static str, badge: EngineSourceBadge) -> CoreEngineRuntime {
        let storage = Arc::new(CoreStorage::open_in_memory().unwrap());
        let coord = Arc::new(ProviderCoordinator::with_backend(
            Arc::new(FastDeterministicBackend { tag }),
            Duration::from_millis(500),
        ));
        CoreEngineRuntime::initialize_from_storage(storage, coord, badge).unwrap()
    }

    #[tokio::test]
    async fn e2e_cloud_connected_admin_rpc_3s_auto_failover_and_local_standalone() {
        // 1. Start a real `piranha_server::PiranhaTcpServer` on `127.0.0.1:0` with `:memory:` CoreEngineRuntime & AuthManager.
        let cloud_runtime = build_in_memory_runtime(
            "cloud",
            EngineSourceBadge::CloudConnected {
                latency_ms: 1,
                node_name: "广州火山云测试节点".to_string(),
            },
        );
        cloud_runtime.perform_cold_start_pull().await;

        let auth = Arc::new(
            AuthManager::new_with_credentials(
                cloud_runtime.storage().clone(),
                "admin",
                "DragonPass888",
            )
            .unwrap(),
        );
        let server = PiranhaTcpServer::bind(
            ServerConfig::new("127.0.0.1:0", "广州火山云测试节点"),
            cloud_runtime.clone(),
            auth,
        )
        .await
        .unwrap();
        let server_addr = server.local_addr().to_string();

        // 2. Start `EngineSourceRouter` in `CloudPreferred` (`failover_timeout_ms = 3000`, `ping_interval_ms = 500`).
        let local_runtime = build_in_memory_runtime("local", EngineSourceBadge::LocalStandalone);
        let router = EngineSourceRouter::with_local_runtime(
            local_runtime,
            RouterConfig {
                initial_mode: RunMode::CloudPreferred,
                failover_timeout_ms: 3_000,
                ping_interval_ms: 500,
                failback_probe_interval_ms: 10_000,
                connect_timeout_ms: 2_000,
                rpc_timeout_ms: 4_000,
                filter_st: true,
                velocity_window_secs: 60,
            },
        );

        let mut unified_sub = router.subscribe_frames();

        // Connect to real encrypted PRNH cloud server.
        let expected_fp = server.server_fingerprint();
        let conn_state = router
            .connect_cloud(CloudConnectionConfig {
                addr: server_addr.clone(),
                username: "admin".to_string(),
                password: "DragonPass888".to_string(),
                device_name: "Test-MacBook".to_string(),
                expected_server_fingerprint: Some(expected_fp.clone()),
            })
            .await
            .unwrap();

        assert_eq!(
            conn_state.cloud_server_fingerprint.as_deref(),
            Some(expected_fp.as_str())
        );

        assert_eq!(conn_state.run_mode, RunMode::CloudPreferred);
        assert!(matches!(
            conn_state.source_badge,
            EngineSourceBadge::CloudConnected { ref node_name, .. } if node_name == "广州火山云测试节点"
        ));
        assert!(!conn_state.local_engine_active);

        // 3. Assert router receives `RadarFrame` with `EngineSourceBadge::CloudConnected`!
        let cloud_frame = tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                let f = unified_sub.recv().await.unwrap();
                if matches!(f.source_badge, EngineSourceBadge::CloudConnected { .. }) {
                    return f;
                }
            }
        })
        .await
        .expect("must receive CloudConnected RadarFrame from real PiranhaTcpServer");
        assert!(matches!(
            cloud_frame.source_badge,
            EngineSourceBadge::CloudConnected { ref node_name, .. } if node_name == "广州火山云测试节点"
        ));
        assert!(!cloud_frame.limit_up_cards.is_empty());

        // 4. Execute `AdminCommand::GetOverview` over the encrypted binary TCP link!
        let admin_resp = router
            .execute_admin_command(AdminCommand::GetOverview)
            .await
            .unwrap();
        match admin_resp {
            AdminResponse::Overview(ov) => {
                assert!(
                    !ov.sessions.is_empty(),
                    "cloud GetOverview should report our active TCP session"
                );
                assert_eq!(ov.sessions[0].device_name, "Test-MacBook");
            }
            other => panic!("expected AdminResponse::Overview from cloud, got {other:?}"),
        }

        // Verify local embedded runtime is strictly dormant (`ForceSleep`) while CloudConnected!
        match router
            .local_runtime()
            .execute_admin_command(AdminCommand::GetOverview, vec![])
            .await
        {
            AdminResponse::Overview(local_ov) => {
                assert_eq!(local_ov.engine_work_mode, EngineWorkMode::ForceSleep);
            }
            other => panic!("expected local overview, got {other:?}"),
        }

        // 5. Shut down the cloud server -> assert within `<= 3.5s` router automatically switches to
        // `EngineSourceBadge::LocalFailoverActive` and delivers live `RadarFrame`s on the SAME channel!
        let shutdown_started = Instant::now();
        server.shutdown().await;

        let failover_frame = tokio::time::timeout(Duration::from_millis(3_500), async {
            loop {
                let f = unified_sub.recv().await.unwrap();
                if matches!(f.source_badge, EngineSourceBadge::LocalFailoverActive { .. }) {
                    return f;
                }
            }
        })
        .await
        .expect("router must auto-failover to LocalFailoverActive within <= 3.5s");

        assert!(
            shutdown_started.elapsed() <= Duration::from_millis(3_500),
            "failover exceeded 3.5s budget: {:?}",
            shutdown_started.elapsed()
        );
        assert!(matches!(
            failover_frame.source_badge,
            EngineSourceBadge::LocalFailoverActive { .. }
        ));
        assert_eq!(failover_frame.limit_up_cards[0].code, "002189");

        let failover_state = router.connection_state();
        assert!(matches!(
            failover_state.source_badge,
            EngineSourceBadge::LocalFailoverActive { .. }
        ));
        assert!(failover_state.local_engine_active);

        // 6. Switch explicitly to `RunMode::LocalOnly` -> assert `LocalStandalone` frames and local `GetOverview`!
        let standalone_state = router.set_run_mode(RunMode::LocalOnly).await.unwrap();
        assert_eq!(standalone_state.run_mode, RunMode::LocalOnly);
        assert_eq!(
            standalone_state.source_badge,
            EngineSourceBadge::LocalStandalone
        );
        assert!(standalone_state.local_engine_active);

        let standalone_frame = tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                let f = unified_sub.recv().await.unwrap();
                if f.source_badge == EngineSourceBadge::LocalStandalone {
                    return f;
                }
            }
        })
        .await
        .expect("must receive LocalStandalone RadarFrame on the same subscriber channel");
        assert_eq!(
            standalone_frame.source_badge,
            EngineSourceBadge::LocalStandalone
        );

        let local_admin_resp = router
            .execute_admin_command(AdminCommand::GetOverview)
            .await
            .unwrap();
        match local_admin_resp {
            AdminResponse::Overview(ov) => {
                assert!(ov.sessions.is_empty());
                assert_ne!(ov.engine_work_mode, EngineWorkMode::ForceSleep);
            }
            other => panic!("expected local Overview, got {other:?}"),
        }

        router.shutdown().await;
    }

    #[tokio::test]
    async fn silent_blackhole_heartbeat_watchdog_triggers_failover_within_budget() {
        use piranha_proto::{
            decode_handshake_header, decode_handshake_payload, encode_handshake_packet,
            ClientEnvelope, ServerEnvelope, ServerHandshake, ServerIdentityKeypair,
            HANDSHAKE_HEADER_LEN,
        };
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        // Spawn a mock server that completes PRNH handshake + AuthOk, then silently blackholes
        // all Ping frames (simulating a half-open network partition with no TCP FIN/RST).
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let blackhole_id = ServerIdentityKeypair::generate();
        let blackhole_fp = blackhole_id.fingerprint_hex();
        let blackhole_task = tokio::spawn(async move {
            let Ok((mut stream, _)) = listener.accept().await else {
                return;
            };
            let mut header8 = [0u8; HANDSHAKE_HEADER_LEN];
            if stream.read_exact(&mut header8).await.is_err() {
                return;
            }
            let Ok((kind, payload_len)) = decode_handshake_header(&header8) else {
                return;
            };
            let mut payload = vec![0u8; payload_len];
            if stream.read_exact(&mut payload).await.is_err() {
                return;
            }
            let Ok(hello) = decode_handshake_payload(kind, &payload) else {
                return;
            };
            let Ok((challenge, cipher)) =
                ServerHandshake::respond(blackhole_id.signing_key(), &hello)
            else {
                return;
            };
            let _ = stream.write_all(&encode_handshake_packet(&challenge)).await;
            let _ = stream.flush().await;

            let (tx_c, rx_c) = cipher.split();
            let mut len_bytes = [0u8; 4];
            if stream.read_exact(&mut len_bytes).await.is_err() {
                return;
            }
            let len = piranha_proto::decode_frame_len(len_bytes).unwrap();
            let mut ct = vec![0u8; len];
            if stream.read_exact(&mut ct).await.is_err() {
                return;
            }
            let _login: ClientEnvelope = rx_c.decode_payload(1, &ct).unwrap();
            let auth_ok = ServerEnvelope::AuthOk {
                session_id: "sess-blackhole".to_string(),
                server_version: "0.1.0".to_string(),
                node_name: "模拟黑洞节点".to_string(),
            };
            let encoded = tx_c.encode_frame(1, &auth_ok).unwrap();
            let _ = stream.write_all(&encoded).await;
            let _ = stream.flush().await;

            // Keep socket open silently for 5s without sending Pong or FIN!
            tokio::time::sleep(Duration::from_secs(5)).await;
            drop(stream);
        });

        let local_runtime = build_in_memory_runtime("local-wd", EngineSourceBadge::LocalStandalone);
        let router = EngineSourceRouter::with_local_runtime(
            local_runtime,
            RouterConfig {
                initial_mode: RunMode::CloudPreferred,
                failover_timeout_ms: 800,
                ping_interval_ms: 200,
                failback_probe_interval_ms: 10_000,
                connect_timeout_ms: 2_000,
                rpc_timeout_ms: 2_000,
                filter_st: true,
                velocity_window_secs: 60,
            },
        );
        let mut sub = router.subscribe_frames();

        let started = Instant::now();
        router
            .connect_cloud(CloudConnectionConfig {
                addr,
                username: "admin".to_string(),
                password: "test-password".to_string(),
                device_name: "Watchdog-Test".to_string(),
                expected_server_fingerprint: Some(blackhole_fp),
            })
            .await
            .unwrap();

        // N3: Mutating AdminCommand (`DeleteReplayDay`) timing out on blackhole cloud MUST NOT
        // silently replay against local SQLite — it returns `CloudMutationOutcomeUnknown`!
        let ts_day = shanghai_ts_ms(2026, 11, 30, 10, 0, 0, 0).unwrap();
        router.local_runtime().perform_cold_start_pull_at(ts_day).await;
        let local_days_before = router.local_runtime().storage().list_replay_days().unwrap();
        assert!(local_days_before.iter().any(|d| d.trading_date == "2026-11-30"));
        let mut_err = router
            .execute_admin_command(AdminCommand::DeleteReplayDay {
                trading_date: "2026-11-30".to_string(),
            })
            .await
            .unwrap_err();
        assert!(
            matches!(mut_err, RouterError::CloudMutationOutcomeUnknown(_)),
            "failed cloud mutation must NEVER fall back to local DB, got {mut_err:?}"
        );
        let local_days_after = router.local_runtime().storage().list_replay_days().unwrap();
        assert!(
            local_days_after
                .iter()
                .any(|d| d.trading_date == "2026-11-30"),
            "local 2026-11-30 archive must remain intact (never deleted on cloud timeout)"
        );

        let frame = tokio::time::timeout(Duration::from_millis(2_000), async {
            loop {
                let f = sub.recv().await.unwrap();
                if matches!(f.source_badge, EngineSourceBadge::LocalFailoverActive { .. }) {
                    return f;
                }
            }
        })
        .await
        .expect("heartbeat watchdog must trigger failover on silent blackhole peer");

        assert!(
            started.elapsed() >= Duration::from_millis(700),
            "should wait until failover_timeout_ms elapsed"
        );
        assert!(matches!(
            frame.source_badge,
            EngineSourceBadge::LocalFailoverActive { ref reason } if reason.contains("心跳超时")
        ));

        router.shutdown().await;
        blackhole_task.abort();
    }

    #[tokio::test]
    async fn cloud_auth_rejection_inspector_time_machine_dict_sync_and_failback() {
        let cloud_runtime = build_in_memory_runtime(
            "cloud-rpc",
            EngineSourceBadge::CloudConnected {
                latency_ms: 1,
                node_name: "广州火山云节点B".to_string(),
            },
        );
        let ts_1000 = shanghai_ts_ms(2026, 11, 30, 10, 0, 0, 0).unwrap();
        cloud_runtime.perform_cold_start_pull_at(ts_1000).await;

        let auth = Arc::new(
            AuthManager::new_with_credentials(
                cloud_runtime.storage().clone(),
                "admin",
                "RightSecret999",
            )
            .unwrap(),
        );
        let server = PiranhaTcpServer::bind(
            ServerConfig::new("127.0.0.1:0", "广州火山云节点B"),
            cloud_runtime.clone(),
            auth.clone(),
        )
        .await
        .unwrap();
        let bound_addr = server.local_addr();
        let addr_str = bound_addr.to_string();
        let server_fp = server.server_fingerprint();

        let local_runtime = build_in_memory_runtime("local-rpc", EngineSourceBadge::LocalStandalone);
        let router = EngineSourceRouter::with_local_runtime(
            local_runtime,
            RouterConfig {
                initial_mode: RunMode::CloudPreferred,
                failover_timeout_ms: 3_000,
                ping_interval_ms: 400,
                failback_probe_interval_ms: 300,
                connect_timeout_ms: 2_000,
                rpc_timeout_ms: 4_000,
                filter_st: true,
                velocity_window_secs: 60,
            },
        );

        // 1. Bad password (with verified pin) must return typed AuthRejected error.
        let bad_err = router
            .connect_cloud(CloudConnectionConfig {
                addr: addr_str.clone(),
                username: "admin".to_string(),
                password: "WrongPassword000".to_string(),
                device_name: "Test-Client".to_string(),
                expected_server_fingerprint: Some(server_fp.clone()),
            })
            .await
            .unwrap_err();
        assert!(matches!(
            bad_err,
            RouterError::Cloud(CloudClientError::AuthRejected {
                code: piranha_proto::AuthErrorCode::InvalidCredentials,
                ..
            })
        ));

        // 2. Valid login succeeds and all RPC methods work over encrypted PRNH TCP.
        router
            .connect_cloud(CloudConnectionConfig {
                addr: addr_str.clone(),
                username: "admin".to_string(),
                password: "RightSecret999".to_string(),
                device_name: "Test-Client".to_string(),
                expected_server_fingerprint: Some(server_fp),
            })
            .await
            .unwrap();

        let detail = router.inspect_stock("002189").await.unwrap().unwrap();
        assert_eq!(detail.code, "002189");
        assert_eq!(detail.name, "中光学");

        let days = router.query_time_machine_days().await.unwrap();
        assert!(days.iter().any(|d| d.trading_date == "2026-11-30"));

        let replay_frame = router
            .query_time_machine_frame("2026-11-30", Some(ts_1000 + 500), "")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(replay_frame.trading_date, "2026-11-30");

        let sync_res = router.sync_local_dict_to_cloud().await.unwrap();
        assert!(sync_res.accepted_count >= 1);

        // 3. Shut down server -> automatic failover -> restart server on same port -> automatic failback!
        let mut status_rx = router.subscribe_status();
        server.shutdown().await;

        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if matches!(
                    status_rx.borrow().source_badge,
                    EngineSourceBadge::LocalFailoverActive { .. }
                ) {
                    break;
                }
                status_rx.changed().await.unwrap();
            }
        })
        .await
        .expect("should enter LocalFailoverActive after server shutdown");

        let server2 = PiranhaTcpServer::bind(
            ServerConfig::new(addr_str.clone(), "广州火山云节点B-恢复"),
            cloud_runtime.clone(),
            auth,
        )
        .await
        .unwrap();

        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                if matches!(
                    status_rx.borrow().source_badge,
                    EngineSourceBadge::CloudConnected { ref node_name, .. }
                        if node_name == "广州火山云节点B-恢复"
                ) {
                    break;
                }
                status_rx.changed().await.unwrap();
            }
        })
        .await
        .expect("should automatically fail back to CloudConnected once cloud node recovers");
        assert!(!router.connection_state().local_engine_active);

        // 4. CloudOnly mode must NOT activate local fallback when cloud drops.
        router.set_run_mode(RunMode::CloudOnly).await.unwrap();
        server2.shutdown().await;

        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if router.connection_state().cloud_node_name.is_none() {
                    break;
                }
                status_rx.changed().await.unwrap();
            }
        })
        .await
        .expect("CloudOnly should observe disconnect");

        assert!(!router.connection_state().local_engine_active);
        assert!(matches!(
            router.execute_admin_command(AdminCommand::GetOverview).await,
            Err(RouterError::CloudDisconnected)
        ));

        router.shutdown().await;
    }

    #[tokio::test]
    async fn tofu_and_explicit_ed25519_pin_reject_rogue_server_identity() {
        let legit_runtime = build_in_memory_runtime(
            "legit",
            EngineSourceBadge::CloudConnected {
                latency_ms: 1,
                node_name: "合法云节点".to_string(),
            },
        );
        let legit_auth = Arc::new(
            AuthManager::new_with_credentials(
                legit_runtime.storage().clone(),
                "admin",
                "LegitPass#2026",
            )
            .unwrap(),
        );
        let legit_server = PiranhaTcpServer::bind(
            ServerConfig::new("127.0.0.1:0", "合法云节点"),
            legit_runtime.clone(),
            legit_auth,
        )
        .await
        .unwrap();
        let addr_str = legit_server.local_addr().to_string();
        let legit_fp = legit_server.server_fingerprint();

        let local_runtime = build_in_memory_runtime("local-tofu", EngineSourceBadge::LocalStandalone);
        let router = EngineSourceRouter::with_local_runtime(local_runtime, RouterConfig::default());

        // 1. Unpinned first-ever connection MUST refuse BEFORE sending credentials (`N1`)!
        let unpinned_err = router
            .connect_cloud(CloudConnectionConfig {
                addr: addr_str.clone(),
                username: "admin".to_string(),
                password: "LegitPass#2026".to_string(),
                device_name: "Pin-Test".to_string(),
                expected_server_fingerprint: None,
            })
            .await
            .unwrap_err();
        assert!(matches!(
            unpinned_err,
            RouterError::Cloud(CloudClientError::UnpinnedServerIdentity { ref observed_fingerprint, .. })
                if observed_fingerprint == &legit_fp
        ));

        // 1b. Explicit probe_server_fingerprint returns Ed25519 fingerprint without credentials.
        let probed_fp = router.probe_server_fingerprint(&addr_str).await.unwrap();
        assert_eq!(probed_fp, legit_fp);

        // 1c. Explicit wrong pin must fail handshake immediately BEFORE sending Login credentials!
        let wrong_fp = "0".repeat(64);
        let wrong_pin_err = router
            .connect_cloud(CloudConnectionConfig {
                addr: addr_str.clone(),
                username: "admin".to_string(),
                password: "LegitPass#2026".to_string(),
                device_name: "Pin-Test".to_string(),
                expected_server_fingerprint: Some(wrong_fp),
            })
            .await
            .unwrap_err();
        assert!(matches!(
            wrong_pin_err,
            RouterError::Cloud(CloudClientError::HandshakeFailed(_))
        ));

        // 2. Approved explicit fingerprint succeeds, persists pin in SQLite, and subsequent
        // reconnect with None enforces the stored pin automatically.
        let state = router
            .connect_cloud(CloudConnectionConfig {
                addr: addr_str.clone(),
                username: "admin".to_string(),
                password: "LegitPass#2026".to_string(),
                device_name: "Pin-Test".to_string(),
                expected_server_fingerprint: Some(probed_fp),
            })
            .await
            .unwrap();
        assert_eq!(state.cloud_server_fingerprint.as_deref(), Some(legit_fp.as_str()));

        // 3. Shut down legit server and spin up a ROGUE server with a fresh Ed25519 key on the same addr
        router.disconnect_cloud().await.unwrap();
        legit_server.shutdown().await;

        let rogue_runtime = build_in_memory_runtime(
            "rogue",
            EngineSourceBadge::CloudConnected {
                latency_ms: 1,
                node_name: "伪造中间人节点".to_string(),
            },
        );
        let rogue_auth = Arc::new(
            AuthManager::new_with_credentials(
                rogue_runtime.storage().clone(),
                "admin",
                "LegitPass#2026",
            )
            .unwrap(),
        );
        let rogue_server = PiranhaTcpServer::bind(
            ServerConfig::new(addr_str.clone(), "伪造中间人节点"),
            rogue_runtime,
            rogue_auth,
        )
        .await
        .unwrap();
        assert_ne!(rogue_server.server_fingerprint(), legit_fp);

        // 4. Reconnecting with expected_server_fingerprint: None MUST FAIL because TOFU pin mismatches rogue key!
        let tofu_reject = router
            .connect_cloud(CloudConnectionConfig {
                addr: addr_str,
                username: "admin".to_string(),
                password: "LegitPass#2026".to_string(),
                device_name: "Pin-Test".to_string(),
                expected_server_fingerprint: None,
            })
            .await
            .unwrap_err();
        assert!(matches!(
            tofu_reject,
            RouterError::Cloud(CloudClientError::HandshakeFailed(_))
        ));

        rogue_server.shutdown().await;
        router.shutdown().await;
    }

    fn build_in_memory_runtime_with_storage(
        tag: &'static str,
        storage: Arc<CoreStorage>,
        badge: EngineSourceBadge,
    ) -> CoreEngineRuntime {
        let coord = Arc::new(ProviderCoordinator::with_backend(
            Arc::new(FastDeterministicBackend { tag }),
            Duration::from_millis(500),
        ));
        CoreEngineRuntime::initialize_from_storage(storage, coord, badge).unwrap()
    }

    #[tokio::test]
    async fn cloud_config_persistence_startup_reconnect_empty_password_disconnect_forget_and_keychain_fallback() {
        use crate::credential_store::InMemoryCredentialStore;

        let cloud_runtime = build_in_memory_runtime(
            "cloud-persist",
            EngineSourceBadge::CloudConnected {
                latency_ms: 1,
                node_name: "持久化测试节点".to_string(),
            },
        );
        let auth = Arc::new(
            AuthManager::new_with_credentials(
                cloud_runtime.storage().clone(),
                "admin",
                "SecretVault#2026",
            )
            .unwrap(),
        );
        let server = PiranhaTcpServer::bind(
            ServerConfig::new("127.0.0.1:0", "持久化测试节点"),
            cloud_runtime.clone(),
            auth.clone(),
        )
        .await
        .unwrap();
        let addr_str = server.local_addr().to_string();
        let server_fp = server.server_fingerprint();

        let shared_storage = Arc::new(CoreStorage::open_in_memory().unwrap());
        let fake_store = Arc::new(InMemoryCredentialStore::new());

        let local_rt1 = build_in_memory_runtime_with_storage(
            "local-p1",
            shared_storage.clone(),
            EngineSourceBadge::LocalStandalone,
        );
        let router1 = EngineSourceRouter::with_local_runtime_and_credential_store(
            local_rt1,
            RouterConfig::default(),
            fake_store.clone(),
        );

        // 1. Successful connect persists non-secret config in SQLite KV and password in credential store.
        let conn1 = router1
            .connect_cloud(CloudConnectionConfig {
                addr: addr_str.clone(),
                username: "admin".to_string(),
                password: "SecretVault#2026".to_string(),
                device_name: "Win-Desktop-01".to_string(),
                expected_server_fingerprint: Some(server_fp.clone()),
            })
            .await
            .unwrap();
        assert!(conn1.credential_warning.is_none());

        let saved_json = shared_storage
            .get_kv(KV_CLOUD_SAVED_CONFIG)
            .unwrap()
            .expect("cloud_saved_config must exist after connect");
        assert!(
            !saved_json.contains("SecretVault#2026"),
            "raw password must NEVER appear in SQLite KV"
        );
        let parsed: serde_json::Value = serde_json::from_str(&saved_json).unwrap();
        assert!(
            parsed.get("password").is_none(),
            "cloud_saved_config JSON must NOT have a password key"
        );
        assert_eq!(parsed["addr"], addr_str.to_ascii_lowercase());
        assert_eq!(parsed["username"], "admin");
        assert_eq!(parsed["device_name"], "Win-Desktop-01");
        assert_eq!(parsed["expected_server_fingerprint"], server_fp);
        assert_eq!(
            shared_storage.get_kv(KV_CLOUD_AUTO_CONNECT).unwrap().as_deref(),
            Some("1")
        );

        let account = cloud_account_key(&addr_str.to_ascii_lowercase(), "admin");
        assert_eq!(
            fake_store.get(CREDENTIAL_SERVICE, &account).unwrap().as_deref(),
            Some("SecretVault#2026")
        );

        let summary = router1.get_saved_cloud_config().await.unwrap().unwrap();
        assert!(summary.has_saved_password);
        assert!(summary.auto_connect);
        assert_eq!(summary.username, "admin");
        assert_eq!(summary.device_name, "Win-Desktop-01");
        let summary_json = serde_json::to_string(&summary).unwrap();
        assert!(!summary_json.contains("SecretVault#2026"));

        // 2. Disconnect keeps saved fields + keychain password, sets cloud_auto_connect = "0".
        router1.disconnect_cloud().await.unwrap();
        assert_eq!(
            shared_storage.get_kv(KV_CLOUD_AUTO_CONNECT).unwrap().as_deref(),
            Some("0")
        );
        assert!(shared_storage.get_kv(KV_CLOUD_SAVED_CONFIG).unwrap().is_some());
        assert_eq!(
            fake_store.get(CREDENTIAL_SERVICE, &account).unwrap().as_deref(),
            Some("SecretVault#2026")
        );
        let after_disc = router1.get_saved_cloud_config().await.unwrap().unwrap();
        assert!(after_disc.has_saved_password);
        assert!(!after_disc.auto_connect);

        // 3. Connecting with an empty password pulls the saved password from credential store.
        let conn_empty_pw = router1
            .connect_cloud(CloudConnectionConfig {
                addr: addr_str.clone(),
                username: "admin".to_string(),
                password: String::new(),
                device_name: "Win-Desktop-01".to_string(),
                expected_server_fingerprint: None,
            })
            .await
            .unwrap();
        assert!(matches!(
            conn_empty_pw.source_badge,
            EngineSourceBadge::CloudConnected { .. }
        ));
        assert_eq!(
            shared_storage.get_kv(KV_CLOUD_AUTO_CONNECT).unwrap().as_deref(),
            Some("1")
        );
        router1.shutdown().await;

        // 4. Startup auto-connect: new router with same storage + fake credential store auto-connects.
        let local_rt2 = build_in_memory_runtime_with_storage(
            "local-p2",
            shared_storage.clone(),
            EngineSourceBadge::LocalStandalone,
        );
        let router2 = EngineSourceRouter::with_local_runtime_and_credential_store(
            local_rt2,
            RouterConfig::default(),
            fake_store.clone(),
        );
        let mut status2_rx = router2.subscribe_status();
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                if matches!(
                    status2_rx.borrow().source_badge,
                    EngineSourceBadge::CloudConnected { .. }
                ) {
                    break;
                }
                status2_rx.changed().await.unwrap();
            }
        })
        .await
        .expect("startup auto-connect must reach CloudConnected");
        router2.shutdown().await;

        // 5. Startup auto-connect failure falls back to local engine without error/modal.
        server.shutdown().await;
        let local_rt3 = build_in_memory_runtime_with_storage(
            "local-p3",
            shared_storage.clone(),
            EngineSourceBadge::LocalStandalone,
        );
        let router3 = EngineSourceRouter::with_local_runtime_and_credential_store(
            local_rt3,
            RouterConfig {
                connect_timeout_ms: 400,
                ..RouterConfig::default()
            },
            fake_store.clone(),
        );
        let mut status3_rx = router3.subscribe_status();
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                let st = status3_rx.borrow().clone();
                if st.local_engine_active
                    && matches!(st.source_badge, EngineSourceBadge::LocalFailoverActive { .. })
                {
                    break;
                }
                status3_rx.changed().await.unwrap();
            }
        })
        .await
        .expect("startup auto-connect failure must fall back to LocalFailoverActive");

        // 6. Forget deletes cloud_saved_config, cloud_auto_connect, and keychain entry.
        router3.forget_saved_cloud_config().await.unwrap();
        assert_eq!(shared_storage.get_kv(KV_CLOUD_SAVED_CONFIG).unwrap(), None);
        assert_eq!(shared_storage.get_kv(KV_CLOUD_AUTO_CONNECT).unwrap(), None);
        assert_eq!(fake_store.get(CREDENTIAL_SERVICE, &account).unwrap(), None);
        assert_eq!(router3.get_saved_cloud_config().await.unwrap(), None);
        router3.shutdown().await;

        // 7. Keychain write failure is non-fatal: connection works, non-secret fields saved, warning returned.
        let server2 = PiranhaTcpServer::bind(
            ServerConfig::new("127.0.0.1:0", "钥匙串降级节点"),
            cloud_runtime,
            auth,
        )
        .await
        .unwrap();
        let addr2 = server2.local_addr().to_string();
        let fp2 = server2.server_fingerprint();

        let failing_store = Arc::new(InMemoryCredentialStore::new());
        failing_store.set_fail_writes(true);
        let storage4 = Arc::new(CoreStorage::open_in_memory().unwrap());
        let local_rt4 = build_in_memory_runtime_with_storage(
            "local-p4",
            storage4.clone(),
            EngineSourceBadge::LocalStandalone,
        );
        let router4 = EngineSourceRouter::with_local_runtime_and_credential_store(
            local_rt4,
            RouterConfig::default(),
            failing_store,
        );

        let conn4 = router4
            .connect_cloud(CloudConnectionConfig {
                addr: addr2,
                username: "admin".to_string(),
                password: "SecretVault#2026".to_string(),
                device_name: "Mac-Test".to_string(),
                expected_server_fingerprint: Some(fp2),
            })
            .await
            .unwrap();
        assert!(matches!(
            conn4.source_badge,
            EngineSourceBadge::CloudConnected { .. }
        ));
        assert_eq!(
            conn4.credential_warning.as_deref(),
            Some(KEYCHAIN_WRITE_WARNING)
        );
        assert!(storage4.get_kv(KV_CLOUD_SAVED_CONFIG).unwrap().is_some());
        let saved4 = router4.get_saved_cloud_config().await.unwrap().unwrap();
        assert!(!saved4.has_saved_password);

        server2.shutdown().await;
        router4.shutdown().await;
    }
}
