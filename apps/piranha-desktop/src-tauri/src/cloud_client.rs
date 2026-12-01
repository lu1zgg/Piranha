//! Encrypted `PRNH` pure-binary TCP client matching `piranha-server` byte-for-byte:
//! X25519 ephemeral forward-secret handshake, directional ChaCha20-Poly1305 + Zstd + MsgPack
//! framing with monotonic `tx_seq` / `rx_seq`, sub-second RTT heartbeat, live `RadarFrame`
//! broadcast, and multiplexed request-ID RPC dispatch.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use piranha_proto::{
    decode_frame_len, decode_handshake_header, decode_handshake_payload, encode_handshake_packet,
    normalize_fingerprint_hex, server_fingerprint_hex, AdminCommand, AdminResponse, AuthErrorCode,
    ClientEnvelope, ClientHandshake, DirectionalCipher, EngineSourceBadge, HandshakePacketKind,
    RadarFrame, ReplayDaySummary, ServerEnvelope, StaticStockDictEntry, StockInspectorDetail,
    WireError, HANDSHAKE_HEADER_LEN,
};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::TcpStream;
use tokio::sync::{broadcast, mpsc, oneshot, watch};

/// Default interval between client-initiated `Ping` heartbeats (`1000ms`).
pub const DEFAULT_PING_INTERVAL: Duration = Duration::from_millis(1_000);

/// Default TCP connect timeout (`3s`).
pub const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(3);

/// Default X25519 handshake + login response timeout (`5s`).
pub const DEFAULT_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);

/// Default RPC request timeout (`8s`).
pub const DEFAULT_RPC_TIMEOUT: Duration = Duration::from_secs(8);

/// Per-frame socket write timeout (`10s`).
const SOCKET_WRITE_TIMEOUT: Duration = Duration::from_secs(10);

/// Outbound command queue capacity per TCP connection.
const OUTBOUND_QUEUE_CAP: usize = 128;

/// Live `RadarFrame` broadcast channel capacity per client instance.
const RADAR_BROADCAST_CAP: usize = 64;

/// Cloud server TCP connection and credential configuration.
///
/// Custom `Debug` redacts `password` so raw secrets are never written to logs.
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CloudConnectionConfig {
    pub addr: String,
    pub username: String,
    pub password: String,
    pub device_name: String,
    /// Optional expected SHA-256 hex fingerprint of the server's Ed25519 identity key.
    /// When `None`, `EngineSourceRouter` enforces Trust-On-First-Use (TOFU) pinning in SQLite.
    #[serde(default)]
    pub expected_server_fingerprint: Option<String>,
}

impl std::fmt::Debug for CloudConnectionConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CloudConnectionConfig")
            .field("addr", &self.addr)
            .field("username", &self.username)
            .field("password", &"[REDACTED]")
            .field("device_name", &self.device_name)
            .field(
                "expected_server_fingerprint",
                &self.expected_server_fingerprint,
            )
            .finish()
    }
}

/// Configurable timing options for `CloudClient` (enables fast deterministic tests).
#[derive(Debug, Clone, Copy)]
pub struct CloudClientOptions {
    pub connect_timeout: Duration,
    pub handshake_timeout: Duration,
    pub rpc_timeout: Duration,
    pub ping_interval: Duration,
}

impl Default for CloudClientOptions {
    fn default() -> Self {
        Self {
            connect_timeout: DEFAULT_CONNECT_TIMEOUT,
            handshake_timeout: DEFAULT_HANDSHAKE_TIMEOUT,
            rpc_timeout: DEFAULT_RPC_TIMEOUT,
            ping_interval: DEFAULT_PING_INTERVAL,
        }
    }
}

/// Authenticated cloud session metadata returned in `ServerEnvelope::AuthOk`
/// together with the verified Ed25519 server SHA-256 fingerprint.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CloudSessionInfo {
    pub addr: String,
    pub session_id: String,
    pub server_version: String,
    pub node_name: String,
    pub server_fingerprint: String,
}

/// Typed error enum for `CloudClient` connection, authentication, framing, and RPC calls.
#[derive(Debug, Error)]
pub enum CloudClientError {
    #[error("无效的云端连接配置: {0}")]
    InvalidConfig(String),

    #[error("连接云端节点 {addr} 失败: {reason}")]
    ConnectFailed { addr: String, reason: String },

    #[error("PRNH X25519 握手失败: {0}")]
    HandshakeFailed(String),

    #[error("未固定服务端 Ed25519 身份指纹（目标 {addr}，探测指纹 sha256:{observed_fingerprint}）：已中止发送登录凭据，请先核验并固定指纹后再登录")]
    UnpinnedServerIdentity {
        addr: String,
        observed_fingerprint: String,
    },

    #[error("云端鉴权被拒绝 ({code:?}): {message}")]
    AuthRejected {
        code: AuthErrorCode,
        message: String,
    },

    #[error("PRNH 协议响应异常: {0}")]
    Protocol(String),

    #[error("云端 RPC 请求超时")]
    RpcTimeout,

    #[error("云端连接已断开: {0}")]
    Disconnected(String),
}

enum PendingReply {
    Admin(oneshot::Sender<Result<AdminResponse, CloudClientError>>),
    Inspector(oneshot::Sender<Result<Option<StockInspectorDetail>, CloudClientError>>),
    TimeMachineDays(oneshot::Sender<Result<Vec<ReplayDaySummary>, CloudClientError>>),
    TimeMachineFrame(oneshot::Sender<Result<Option<RadarFrame>, CloudClientError>>),
    StaticDictUpload(oneshot::Sender<Result<(u32, String), CloudClientError>>),
}

impl PendingReply {
    fn fail(self, err: CloudClientError) {
        match self {
            Self::Admin(tx) => {
                let _ = tx.send(Err(err));
            }
            Self::Inspector(tx) => {
                let _ = tx.send(Err(err));
            }
            Self::TimeMachineDays(tx) => {
                let _ = tx.send(Err(err));
            }
            Self::TimeMachineFrame(tx) => {
                let _ = tx.send(Err(err));
            }
            Self::StaticDictUpload(tx) => {
                let _ = tx.send(Err(err));
            }
        }
    }
}

struct SharedClientState {
    session: CloudSessionInfo,
    rpc_timeout: Duration,
    outbound_tx: mpsc::Sender<ClientEnvelope>,
    radar_tx: broadcast::Sender<RadarFrame>,
    pending: Mutex<HashMap<u64, PendingReply>>,
    next_req_id: AtomicU64,
    latency_ms: AtomicU32,
    has_measured_rtt: AtomicBool,
    last_ping_ts_ms: AtomicI64,
    last_alive_ms: AtomicI64,
    connected: AtomicBool,
    shutdown_tx: watch::Sender<bool>,
    disconnect_tx: watch::Sender<Option<String>>,
    disconnect_rx: watch::Receiver<Option<String>>,
}

impl SharedClientState {
    fn lock_pending(&self) -> MutexGuard<'_, HashMap<u64, PendingReply>> {
        match self.pending.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        }
    }

    fn alloc_req_id(&self) -> u64 {
        self.next_req_id.fetch_add(1, Ordering::Relaxed) + 1
    }

    fn mark_disconnected(&self, reason: String) {
        self.connected.store(false, Ordering::SeqCst);
        let _ = self.shutdown_tx.send(true);
        let already_set = self.disconnect_rx.borrow().is_some();
        if !already_set {
            let _ = self.disconnect_tx.send(Some(reason.clone()));
        }
        let mut pending = self.lock_pending();
        for (_, waiter) in pending.drain() {
            waiter.fail(CloudClientError::Disconnected(reason.clone()));
        }
    }
}

/// Thread-safe, cheaply cloneable `PRNH` encrypted binary TCP client handle.
#[derive(Clone)]
pub struct CloudClient {
    inner: Arc<SharedClientState>,
}

impl CloudClient {
    /// Connects to `piranha-server` using default timeouts and `1000ms` heartbeat interval.
    pub async fn connect(config: CloudConnectionConfig) -> Result<Self, CloudClientError> {
        Self::connect_with_options(config, CloudClientOptions::default()).await
    }

    /// Probes the target server's authenticated Ed25519 identity SHA-256 fingerprint via the
    /// `"PRNH"` X25519 + Ed25519 handshake WITHOUT transmitting any administrator credentials (`N1`).
    pub async fn probe_server_fingerprint(
        addr: &str,
        options: CloudClientOptions,
    ) -> Result<String, CloudClientError> {
        let trimmed = addr.trim().to_string();
        if trimmed.is_empty() {
            return Err(CloudClientError::InvalidConfig(
                "云端服务器地址不能为空".to_string(),
            ));
        }

        let mut stream =
            tokio::time::timeout(options.connect_timeout, TcpStream::connect(&trimmed))
                .await
                .map_err(|_| CloudClientError::ConnectFailed {
                    addr: trimmed.clone(),
                    reason: "TCP 连接超时".to_string(),
                })?
                .map_err(|e| CloudClientError::ConnectFailed {
                    addr: trimmed.clone(),
                    reason: e.to_string(),
                })?;
        let _ = stream.set_nodelay(true);

        let (_, server_identity_pub) =
            tokio::time::timeout(options.handshake_timeout, async {
                let (client_hs, hello) = ClientHandshake::new();
                let hello_bytes = encode_handshake_packet(&hello);
                stream
                    .write_all(&hello_bytes)
                    .await
                    .map_err(|e| CloudClientError::HandshakeFailed(e.to_string()))?;
                stream
                    .flush()
                    .await
                    .map_err(|e| CloudClientError::HandshakeFailed(e.to_string()))?;

                let mut header8 = [0u8; HANDSHAKE_HEADER_LEN];
                stream
                    .read_exact(&mut header8)
                    .await
                    .map_err(|e| CloudClientError::HandshakeFailed(e.to_string()))?;
                let (kind, payload_len) = decode_handshake_header(&header8)
                    .map_err(|e| CloudClientError::HandshakeFailed(e.to_string()))?;
                if kind != HandshakePacketKind::ServerChallenge {
                    return Err(CloudClientError::HandshakeFailed(format!(
                        "expected ServerChallenge, got {kind:?}"
                    )));
                }
                let mut payload = vec![0u8; payload_len];
                stream
                    .read_exact(&mut payload)
                    .await
                    .map_err(|e| CloudClientError::HandshakeFailed(e.to_string()))?;
                let challenge = decode_handshake_payload(kind, &payload)
                    .map_err(|e| CloudClientError::HandshakeFailed(e.to_string()))?;
                client_hs
                    .complete_with_fingerprint(&challenge, None)
                    .map_err(|e| CloudClientError::HandshakeFailed(e.to_string()))
            })
            .await
            .map_err(|_| CloudClientError::HandshakeFailed("握手超时".to_string()))??;

        let _ = stream.shutdown().await;
        Ok(server_fingerprint_hex(&server_identity_pub))
    }

    /// Connects to `piranha-server`, runs the authenticated `"PRNH"` X25519 + Ed25519 handshake,
    /// requires a verified pinned server fingerprint BEFORE transmitting `ClientEnvelope::Login`
    /// (`N1`), and spawns dedicated reader, writer, and heartbeat tasks.
    pub async fn connect_with_options(
        config: CloudConnectionConfig,
        options: CloudClientOptions,
    ) -> Result<Self, CloudClientError> {
        let addr = config.addr.trim().to_string();
        if addr.is_empty() {
            return Err(CloudClientError::InvalidConfig(
                "云端服务器地址不能为空".to_string(),
            ));
        }
        if config.username.trim().is_empty() || config.password.is_empty() {
            return Err(CloudClientError::InvalidConfig(
                "管理员账号与口令不能为空".to_string(),
            ));
        }
        let device_name = if config.device_name.trim().is_empty() {
            "Piranha-Desktop".to_string()
        } else {
            config.device_name.trim().to_string()
        };

        let expected_fp = match config
            .expected_server_fingerprint
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(raw) => Some(
                normalize_fingerprint_hex(raw)
                    .map_err(|e| CloudClientError::InvalidConfig(e.to_string()))?,
            ),
            None => None,
        };

        // 1. Raw TCP connect + TCP_NODELAY
        let mut stream = tokio::time::timeout(options.connect_timeout, TcpStream::connect(&addr))
            .await
            .map_err(|_| CloudClientError::ConnectFailed {
                addr: addr.clone(),
                reason: "TCP 连接超时".to_string(),
            })?
            .map_err(|e| CloudClientError::ConnectFailed {
                addr: addr.clone(),
                reason: e.to_string(),
            })?;
        let _ = stream.set_nodelay(true);

        // 2. Authenticated "PRNH" X25519 + Ed25519 ephemeral handshake (`ClientHello` -> `ServerChallenge`)
        let (session_cipher, server_identity_pub) =
            tokio::time::timeout(options.handshake_timeout, async {
                let (client_hs, hello) = ClientHandshake::new();
                let hello_bytes = encode_handshake_packet(&hello);
                stream
                    .write_all(&hello_bytes)
                    .await
                    .map_err(|e| CloudClientError::HandshakeFailed(e.to_string()))?;
                stream
                    .flush()
                    .await
                    .map_err(|e| CloudClientError::HandshakeFailed(e.to_string()))?;

                let mut header8 = [0u8; HANDSHAKE_HEADER_LEN];
                stream
                    .read_exact(&mut header8)
                    .await
                    .map_err(|e| CloudClientError::HandshakeFailed(e.to_string()))?;
                let (kind, payload_len) = decode_handshake_header(&header8)
                    .map_err(|e| CloudClientError::HandshakeFailed(e.to_string()))?;
                if kind != HandshakePacketKind::ServerChallenge {
                    return Err(CloudClientError::HandshakeFailed(format!(
                        "expected ServerChallenge, got {kind:?}"
                    )));
                }
                let mut payload = vec![0u8; payload_len];
                stream
                    .read_exact(&mut payload)
                    .await
                    .map_err(|e| CloudClientError::HandshakeFailed(e.to_string()))?;
                let challenge = decode_handshake_payload(kind, &payload)
                    .map_err(|e| CloudClientError::HandshakeFailed(e.to_string()))?;
                client_hs
                    .complete_with_fingerprint(&challenge, expected_fp.as_deref())
                    .map_err(|e| CloudClientError::HandshakeFailed(e.to_string()))
            })
            .await
            .map_err(|_| CloudClientError::HandshakeFailed("握手超时".to_string()))??;

        let verified_fingerprint = server_fingerprint_hex(&server_identity_pub);
        // N1: NEVER transmit Login credentials to an unpinned endpoint! If no expected fingerprint
        // was explicitly supplied or previously pinned, abort BEFORE sending Login and surface the
        // observed fingerprint for human / out-of-band approval.
        if expected_fp.is_none() {
            let _ = stream.shutdown().await;
            return Err(CloudClientError::UnpinnedServerIdentity {
                addr,
                observed_fingerprint: verified_fingerprint,
            });
        }

        let (tx_cipher, rx_cipher) = session_cipher.split();
        let (mut reader, mut writer) = stream.into_split();
        let mut tx_seq: u64 = 1;
        let mut rx_seq: u64 = 1;

        // 3. Encrypted first-frame Login + AuthOk verification
        let login_started_ms = now_epoch_ms();
        let login_env = ClientEnvelope::Login {
            username: config.username.trim().to_string(),
            password: config.password,
            device_name,
        };
        let auth_reply = tokio::time::timeout(options.handshake_timeout, async {
            write_client_envelope(&mut writer, &tx_cipher, &mut tx_seq, &login_env)
                .await
                .map_err(|e| CloudClientError::HandshakeFailed(e.to_string()))?;
            read_server_envelope(&mut reader, &rx_cipher, &mut rx_seq)
                .await
                .map_err(|e| CloudClientError::HandshakeFailed(e.to_string()))
        })
        .await
        .map_err(|_| CloudClientError::HandshakeFailed("登录鉴权响应超时".to_string()))??;

        let session = match auth_reply {
            ServerEnvelope::AuthOk {
                session_id,
                server_version,
                node_name,
            } => CloudSessionInfo {
                addr,
                session_id,
                server_version,
                node_name,
                server_fingerprint: verified_fingerprint,
            },
            ServerEnvelope::AuthErr { code, message } => {
                let _ = writer.shutdown().await;
                return Err(CloudClientError::AuthRejected { code, message });
            }
            other => {
                let _ = writer.shutdown().await;
                return Err(CloudClientError::Protocol(format!(
                    "expected AuthOk after Login, got {other:?}"
                )));
            }
        };

        let now_ms = now_epoch_ms();
        let initial_rtt = now_ms.saturating_sub(login_started_ms).clamp(1, 5_000) as u32;
        let (outbound_tx, outbound_rx) = mpsc::channel(OUTBOUND_QUEUE_CAP);
        let (radar_tx, _) = broadcast::channel(RADAR_BROADCAST_CAP);
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let (disconnect_tx, disconnect_rx) = watch::channel(None);

        let inner = Arc::new(SharedClientState {
            session,
            rpc_timeout: options.rpc_timeout,
            outbound_tx,
            radar_tx,
            pending: Mutex::new(HashMap::new()),
            next_req_id: AtomicU64::new(0),
            latency_ms: AtomicU32::new(initial_rtt),
            has_measured_rtt: AtomicBool::new(false),
            last_ping_ts_ms: AtomicI64::new(0),
            last_alive_ms: AtomicI64::new(now_ms),
            connected: AtomicBool::new(true),
            shutdown_tx,
            disconnect_tx,
            disconnect_rx,
        });

        // 4. Spawn dedicated writer, reader, and heartbeat tasks
        tokio::spawn(run_writer_task(
            writer,
            tx_cipher,
            tx_seq,
            outbound_rx,
            shutdown_rx.clone(),
            inner.clone(),
        ));

        tokio::spawn(run_reader_task(
            reader,
            rx_cipher,
            rx_seq,
            shutdown_rx.clone(),
            inner.clone(),
        ));

        let ping_interval = options.ping_interval.max(Duration::from_millis(50));
        tokio::spawn(run_heartbeat_task(ping_interval, shutdown_rx, inner.clone()));

        Ok(Self { inner })
    }

    /// Returns authenticated cloud session metadata (`session_id`, `server_version`, `node_name`).
    pub fn session_info(&self) -> &CloudSessionInfo {
        &self.inner.session
    }

    /// Returns latest measured round-trip latency in milliseconds.
    pub fn latency_ms(&self) -> u32 {
        self.inner.latency_ms.load(Ordering::Relaxed).max(1)
    }

    /// Returns epoch milliseconds of the most recent valid packet received from `piranha-server`.
    pub fn last_alive_ms(&self) -> i64 {
        self.inner.last_alive_ms.load(Ordering::Relaxed)
    }

    /// Returns `true` while the encrypted TCP session is active.
    pub fn is_connected(&self) -> bool {
        self.inner.connected.load(Ordering::SeqCst)
    }

    /// Subscribes to disconnect notifications (`Some(reason)` once closed or kicked).
    pub fn subscribe_disconnect(&self) -> watch::Receiver<Option<String>> {
        self.inner.disconnect_rx.clone()
    }

    /// Subscribes to real-time `RadarFrame` pushes arriving from `piranha-server`.
    pub fn subscribe_radar_frames(&self) -> broadcast::Receiver<RadarFrame> {
        self.inner.radar_tx.subscribe()
    }

    /// Sends `ClientEnvelope::SubscribeRadar` to start or update live cloud frame streaming.
    pub async fn subscribe_radar(
        &self,
        filter_st: bool,
        velocity_window_secs: u16,
    ) -> Result<(), CloudClientError> {
        self.send_envelope(ClientEnvelope::SubscribeRadar {
            filter_st,
            velocity_window_secs,
        })
        .await
    }

    /// Sends `ClientEnvelope::UnsubscribeRadar` to stop live cloud frame pushes.
    pub async fn unsubscribe_radar(&self) -> Result<(), CloudClientError> {
        self.send_envelope(ClientEnvelope::UnsubscribeRadar).await
    }

    /// Executes an administrative RPC command on `piranha-server`.
    pub async fn execute_admin(
        &self,
        command: AdminCommand,
    ) -> Result<AdminResponse, CloudClientError> {
        let req_id = self.inner.alloc_req_id();
        let (tx, rx) = oneshot::channel();
        self.register_pending(req_id, PendingReply::Admin(tx))?;
        if let Err(err) = self
            .send_envelope(ClientEnvelope::AdminRpc { req_id, command })
            .await
        {
            self.remove_pending(req_id);
            return Err(err);
        }
        self.await_rpc(req_id, rx).await
    }

    /// Queries full `StockInspectorDetail` for `code` from `piranha-server`.
    pub async fn query_inspector(
        &self,
        code: impl Into<String>,
    ) -> Result<Option<StockInspectorDetail>, CloudClientError> {
        let req_id = self.inner.alloc_req_id();
        let (tx, rx) = oneshot::channel();
        self.register_pending(req_id, PendingReply::Inspector(tx))?;
        if let Err(err) = self
            .send_envelope(ClientEnvelope::QueryStockInspector {
                req_id,
                code: code.into(),
            })
            .await
        {
            self.remove_pending(req_id);
            return Err(err);
        }
        self.await_rpc(req_id, rx).await
    }

    /// Queries available archived Time-Machine trading days from `piranha-server`.
    pub async fn query_time_machine_days(&self) -> Result<Vec<ReplayDaySummary>, CloudClientError> {
        let req_id = self.inner.alloc_req_id();
        let (tx, rx) = oneshot::channel();
        self.register_pending(req_id, PendingReply::TimeMachineDays(tx))?;
        if let Err(err) = self
            .send_envelope(ClientEnvelope::QueryTimeMachineDays { req_id })
            .await
        {
            self.remove_pending(req_id);
            return Err(err);
        }
        self.await_rpc(req_id, rx).await
    }

    /// Queries a historical `RadarFrame` from `piranha-server`'s Time-Machine archive.
    pub async fn query_time_machine_frame(
        &self,
        trading_date: impl Into<String>,
        ts_ms: Option<i64>,
        time_hhmmss: impl Into<String>,
    ) -> Result<Option<RadarFrame>, CloudClientError> {
        let req_id = self.inner.alloc_req_id();
        let (tx, rx) = oneshot::channel();
        self.register_pending(req_id, PendingReply::TimeMachineFrame(tx))?;
        if let Err(err) = self
            .send_envelope(ClientEnvelope::QueryTimeMachineFrame {
                req_id,
                trading_date: trading_date.into(),
                time_hhmmss: time_hhmmss.into(),
                ts_ms,
            })
            .await
        {
            self.remove_pending(req_id);
            return Err(err);
        }
        self.await_rpc(req_id, rx).await
    }

    /// Uploads residential-IP static stock dictionary entries to `piranha-server`.
    pub async fn upload_static_dict(
        &self,
        sync_date: impl Into<String>,
        entries: Vec<StaticStockDictEntry>,
    ) -> Result<(u32, String), CloudClientError> {
        let req_id = self.inner.alloc_req_id();
        let (tx, rx) = oneshot::channel();
        self.register_pending(req_id, PendingReply::StaticDictUpload(tx))?;
        if let Err(err) = self
            .send_envelope(ClientEnvelope::UploadStaticDict {
                req_id,
                sync_date: sync_date.into(),
                entries,
            })
            .await
        {
            self.remove_pending(req_id);
            return Err(err);
        }
        self.await_rpc(req_id, rx).await
    }

    /// Gracefully closes the encrypted TCP session and cancels all background tasks.
    pub fn disconnect(&self) {
        self.inner
            .mark_disconnected("客户端主动断开云端连接".to_string());
    }

    fn register_pending(
        &self,
        req_id: u64,
        waiter: PendingReply,
    ) -> Result<(), CloudClientError> {
        if !self.is_connected() {
            return Err(CloudClientError::Disconnected(
                self.current_disconnect_reason(),
            ));
        }
        self.inner.lock_pending().insert(req_id, waiter);
        Ok(())
    }

    fn remove_pending(&self, req_id: u64) {
        self.inner.lock_pending().remove(&req_id);
    }

    async fn send_envelope(&self, envelope: ClientEnvelope) -> Result<(), CloudClientError> {
        if !self.is_connected() {
            return Err(CloudClientError::Disconnected(
                self.current_disconnect_reason(),
            ));
        }
        self.inner
            .outbound_tx
            .send(envelope)
            .await
            .map_err(|_| CloudClientError::Disconnected(self.current_disconnect_reason()))
    }

    async fn await_rpc<T>(
        &self,
        req_id: u64,
        rx: oneshot::Receiver<Result<T, CloudClientError>>,
    ) -> Result<T, CloudClientError> {
        match tokio::time::timeout(self.inner.rpc_timeout, rx).await {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => Err(CloudClientError::Disconnected(
                self.current_disconnect_reason(),
            )),
            Err(_) => {
                self.remove_pending(req_id);
                Err(CloudClientError::RpcTimeout)
            }
        }
    }

    fn current_disconnect_reason(&self) -> String {
        self.inner
            .disconnect_rx
            .borrow()
            .clone()
            .unwrap_or_else(|| "TCP 会话已关闭".to_string())
    }
}

async fn run_writer_task(
    mut writer: OwnedWriteHalf,
    tx_cipher: DirectionalCipher,
    mut tx_seq: u64,
    mut outbound_rx: mpsc::Receiver<ClientEnvelope>,
    mut shutdown_rx: watch::Receiver<bool>,
    state: Arc<SharedClientState>,
) {
    loop {
        if *shutdown_rx.borrow() {
            break;
        }
        tokio::select! {
            biased;
            changed = shutdown_rx.changed() => {
                if changed.is_err() || *shutdown_rx.borrow() {
                    break;
                }
            }
            maybe_env = outbound_rx.recv() => {
                match maybe_env {
                    Some(env) => {
                        if let Err(err) = write_client_envelope(&mut writer, &tx_cipher, &mut tx_seq, &env).await {
                            state.mark_disconnected(format!("云端链路写入失败: {err}"));
                            break;
                        }
                    }
                    None => break,
                }
            }
        }
    }
    let _ = writer.shutdown().await;
}

async fn run_reader_task(
    mut reader: OwnedReadHalf,
    rx_cipher: DirectionalCipher,
    mut rx_seq: u64,
    mut shutdown_rx: watch::Receiver<bool>,
    state: Arc<SharedClientState>,
) {
    loop {
        if *shutdown_rx.borrow() {
            break;
        }

        let env_res = tokio::select! {
            biased;
            changed = shutdown_rx.changed() => {
                if changed.is_err() || *shutdown_rx.borrow() {
                    break;
                }
                continue;
            }
            res = read_server_envelope(&mut reader, &rx_cipher, &mut rx_seq) => res,
        };

        let envelope = match env_res {
            Ok(env) => env,
            Err(err) => {
                state.mark_disconnected(format!("云端连接中断: {err}"));
                break;
            }
        };

        let now_ms = now_epoch_ms();
        state.last_alive_ms.store(now_ms, Ordering::Relaxed);

        match envelope {
            ServerEnvelope::Pong { client_ts_ms, .. } => {
                // N8: Validate echoed ping timestamp against last sent Ping and use checked_sub!
                let expected_ping = state.last_ping_ts_ms.load(Ordering::Relaxed);
                if expected_ping > 0 && client_ts_ms == expected_ping {
                    if let Some(delta_ms) = now_ms.checked_sub(client_ts_ms) {
                        if delta_ms >= 0 {
                            let rtt = delta_ms.clamp(1, 60_000) as u32;
                            state.latency_ms.store(rtt, Ordering::Relaxed);
                            state.has_measured_rtt.store(true, Ordering::Relaxed);
                        }
                    }
                }
            }
            ServerEnvelope::RadarPush(mut frame) => {
                if state.has_measured_rtt.load(Ordering::Relaxed) {
                    let measured = state.latency_ms.load(Ordering::Relaxed).max(1);
                    frame.source_badge = EngineSourceBadge::CloudConnected {
                        latency_ms: measured,
                        node_name: state.session.node_name.clone(),
                    };
                }
                let _ = state.radar_tx.send(*frame);
            }
            ServerEnvelope::AdminReply { req_id, response } => {
                if let Some(waiter) = state.lock_pending().remove(&req_id) {
                    match waiter {
                        PendingReply::Admin(tx) => {
                            let _ = tx.send(Ok(response));
                        }
                        other => other.fail(CloudClientError::Protocol(
                            "unexpected AdminReply for non-admin req_id".to_string(),
                        )),
                    }
                }
            }
            ServerEnvelope::StockInspectorReply { req_id, detail } => {
                if let Some(waiter) = state.lock_pending().remove(&req_id) {
                    match waiter {
                        PendingReply::Inspector(tx) => {
                            let _ = tx.send(Ok(detail.map(|b| *b)));
                        }
                        other => other.fail(CloudClientError::Protocol(
                            "unexpected StockInspectorReply for mismatched req_id".to_string(),
                        )),
                    }
                }
            }
            ServerEnvelope::TimeMachineDaysReply { req_id, days } => {
                if let Some(waiter) = state.lock_pending().remove(&req_id) {
                    match waiter {
                        PendingReply::TimeMachineDays(tx) => {
                            let _ = tx.send(Ok(days));
                        }
                        other => other.fail(CloudClientError::Protocol(
                            "unexpected TimeMachineDaysReply for mismatched req_id".to_string(),
                        )),
                    }
                }
            }
            ServerEnvelope::TimeMachineFrameReply { req_id, frame } => {
                if let Some(waiter) = state.lock_pending().remove(&req_id) {
                    match waiter {
                        PendingReply::TimeMachineFrame(tx) => {
                            let _ = tx.send(Ok(frame.map(|b| *b)));
                        }
                        other => other.fail(CloudClientError::Protocol(
                            "unexpected TimeMachineFrameReply for mismatched req_id".to_string(),
                        )),
                    }
                }
            }
            ServerEnvelope::StaticDictUploadReply {
                req_id,
                accepted_count,
                message,
            } => {
                if let Some(waiter) = state.lock_pending().remove(&req_id) {
                    match waiter {
                        PendingReply::StaticDictUpload(tx) => {
                            let _ = tx.send(Ok((accepted_count, message)));
                        }
                        other => other.fail(CloudClientError::Protocol(
                            "unexpected StaticDictUploadReply for mismatched req_id".to_string(),
                        )),
                    }
                }
            }
            ServerEnvelope::AuthErr { code, message } => {
                state.mark_disconnected(format!("会话鉴权终止 ({code:?}): {message}"));
                break;
            }
            ServerEnvelope::AuthOk { .. } => {}
        }
    }
}

async fn run_heartbeat_task(
    ping_interval: Duration,
    mut shutdown_rx: watch::Receiver<bool>,
    state: Arc<SharedClientState>,
) {
    let mut ticker = tokio::time::interval(ping_interval);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    loop {
        tokio::select! {
            biased;
            changed = shutdown_rx.changed() => {
                if changed.is_err() || *shutdown_rx.borrow() {
                    break;
                }
            }
            _ = ticker.tick() => {
                let ts = now_epoch_ms();
                state.last_ping_ts_ms.store(ts, Ordering::Relaxed);
                let ping = ClientEnvelope::Ping {
                    client_ts_ms: ts,
                };
                if state.outbound_tx.try_send(ping).is_err() && !state.connected.load(Ordering::SeqCst) {
                    break;
                }
            }
        }
    }
}

#[derive(Debug, Error)]
enum FrameIoError {
    #[error("I/O 错误: {0}")]
    Io(#[from] std::io::Error),
    #[error("协议帧校验失败: {0}")]
    Wire(#[from] WireError),
    #[error("写入超时")]
    WriteTimeout,
    #[error("帧序号溢出")]
    SeqOverflow,
}

async fn write_client_envelope(
    writer: &mut OwnedWriteHalf,
    tx_cipher: &DirectionalCipher,
    tx_seq: &mut u64,
    envelope: &ClientEnvelope,
) -> Result<(), FrameIoError> {
    let seq = *tx_seq;
    *tx_seq = tx_seq.checked_add(1).ok_or(FrameIoError::SeqOverflow)?;
    let encoded = tx_cipher.encode_frame(seq, envelope)?;
    tokio::time::timeout(SOCKET_WRITE_TIMEOUT, async {
        writer.write_all(&encoded).await?;
        writer.flush().await?;
        Ok::<(), std::io::Error>(())
    })
    .await
    .map_err(|_| FrameIoError::WriteTimeout)??;
    Ok(())
}

async fn read_server_envelope(
    reader: &mut OwnedReadHalf,
    rx_cipher: &DirectionalCipher,
    rx_seq: &mut u64,
) -> Result<ServerEnvelope, FrameIoError> {
    let mut len_bytes = [0u8; 4];
    reader.read_exact(&mut len_bytes).await?;
    let frame_len = decode_frame_len(len_bytes)?;
    let mut ciphertext = vec![0u8; frame_len];
    reader.read_exact(&mut ciphertext).await?;
    let seq = *rx_seq;
    *rx_seq = rx_seq.checked_add(1).ok_or(FrameIoError::SeqOverflow)?;
    let envelope = rx_cipher.decode_payload(seq, &ciphertext)?;
    Ok(envelope)
}

#[inline]
pub(crate) fn now_epoch_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cloud_connection_config_debug_redacts_password() {
        let cfg = CloudConnectionConfig {
            addr: "127.0.0.1:39527".to_string(),
            username: "admin".to_string(),
            password: "SuperSecretPassword123!".to_string(),
            device_name: "MacBook-Pro".to_string(),
            expected_server_fingerprint: None,
        };
        let rendered = format!("{cfg:?}");
        assert!(rendered.contains("127.0.0.1:39527"));
        assert!(rendered.contains("[REDACTED]"));
        assert!(!rendered.contains("SuperSecretPassword123!"));
    }
}
