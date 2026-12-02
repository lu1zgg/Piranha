//! Zero-HTTP `PRNH` encrypted binary TCP server, X25519 ephemeral forward-secret
//! handshake, monotonic directional ChaCha20-Poly1305 framing, live `RadarFrame`
//! streaming, and 6-module Server Admin RPC handler.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::path::Path;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, RwLock, RwLockReadGuard, RwLockWriteGuard};
use std::time::{Duration, Instant};

use chrono::Utc;
use piranha_core::{
    shanghai_ts_ms, sync_and_persist_ths_concepts, CoreEngineRuntime, ThsConceptSyncOutcome,
    MAX_REPLAY_EXPORT_BYTES,
};
use piranha_proto::{
    decode_frame_len_bounded, decode_handshake_header, decode_handshake_payload,
    encode_handshake_packet, verify_magic_prefix, AdminCommand, AdminResponse, AuthErrorCode,
    ClientEnvelope, DirectionalCipher, EngineSourceBadge, HandshakePacketKind, RadarFrame,
    ServerEnvelope, ServerHandshake, ServerIdentityKeypair, SessionClientInfo, WireError,
    HANDSHAKE_HEADER_LEN, MAX_DECOMPRESSED_LEN, MAX_FRAME_LEN, MAX_PRE_AUTH_DECOMPRESSED_LEN,
    MAX_PRE_AUTH_FRAME_LEN,
};
use rand_core::{OsRng, RngCore};
use sysinfo::{CpuRefreshKind, Disks, MemoryRefreshKind, RefreshKind, System};
use thiserror::Error;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{broadcast, mpsc, watch, OwnedSemaphorePermit, RwLock as AsyncRwLock, Semaphore};
use tokio::task::JoinHandle;

use crate::auth::{load_or_init_server_identity, AuthFailure, AuthManager};

/// Default TCP bind address for `piranha-server` on the Volcengine Guangzhou VPS.
pub const DEFAULT_BIND_ADDR: &str = "0.0.0.0:39527";

/// Default cloud node display badge name.
pub const DEFAULT_NODE_NAME: &str = "广州火山云";

/// Default timeout to receive the initial 4-byte `"PRNH"` magic prefix (`3000ms`).
pub const DEFAULT_MAGIC_TIMEOUT: Duration = Duration::from_millis(3_000);

/// Default timeout to complete the unencrypted X25519 `ClientHello` -> `ServerChallenge` exchange (`5s`).
pub const DEFAULT_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);

/// Default timeout for the first encrypted `ClientEnvelope::Login` packet (`10s`).
pub const DEFAULT_LOGIN_TIMEOUT: Duration = Duration::from_secs(10);

/// Default idle read timeout on authenticated sessions (`120s`).
pub const DEFAULT_IDLE_READ_TIMEOUT: Duration = Duration::from_secs(120);

/// Maximum concurrent unauthenticated connections permitted from a single source IP (`H2`).
pub const MAX_PRE_AUTH_PER_IP: usize = 4;

/// Global in-flight ciphertext byte budget acquired prior to allocating frame buffers (`64 MiB`, `H2`).
pub const MAX_INFLIGHT_CIPHERTEXT_BYTES: usize = 64 * 1024 * 1024;

/// Maximum concurrent blocking `Argon2id` verification/hashing operations (`H3`).
pub const MAX_CONCURRENT_AUTH_WORK: usize = 4;

/// Maximum concurrent blocking Zstd/MsgPack/AEAD codec operations (`H3` residual).
pub const MAX_CONCURRENT_CODEC_WORK: usize = 8;

/// Per-session outbound queued reply byte budget (`16 MiB`, `M7` residual).
pub const MAX_SESSION_OUTBOUND_QUEUE_BYTES: usize = 16 * 1024 * 1024;

/// Global concurrent in-flight/queued replay export byte budget across all sessions (`32 MiB`, `M7`).
pub const MAX_GLOBAL_EXPORT_BYTES: usize = 32 * 1024 * 1024;

/// Maximum concurrent replay export constructions globally across all sessions (`F1`).
pub const MAX_CONCURRENT_GLOBAL_EXPORTS: usize = 2;

/// Maximum wait time to acquire an `Argon2id` worker permit before rejecting as overloaded (`1500ms`).
const AUTH_WORK_ACQUIRE_TIMEOUT: Duration = Duration::from_millis(1_500);

/// Maximum wait time to acquire a codec worker permit (`5s`).
const CODEC_WORK_ACQUIRE_TIMEOUT: Duration = Duration::from_secs(5);

/// Maximum wait time to acquire ciphertext buffer budget permits (`5s`).
const CIPHERTEXT_BUDGET_TIMEOUT: Duration = Duration::from_secs(5);

/// Maximum wait time to acquire outbound queue byte permits (`10s`).
const OUTBOUND_BUDGET_TIMEOUT: Duration = Duration::from_secs(10);

/// Per-frame socket write timeout to prevent half-open dead peers from stalling writer tasks (`10s`).
const SOCKET_WRITE_TIMEOUT: Duration = Duration::from_secs(10);

/// Outbound per-session RPC reply channel capacity.
const SESSION_REPLY_QUEUE_CAP: usize = 64;

/// Minimum interval between `sysinfo` kernel refreshes when `GetOverview` is polled rapidly.
const TELEMETRY_MIN_REFRESH_INTERVAL: Duration = Duration::from_millis(500);

/// Errors returned when binding or operating `PiranhaTcpServer`.
#[derive(Debug, Error)]
pub enum ServerError {
    #[error("TCP 监听绑定失败 ({addr}): {source}")]
    BindFailed {
        addr: String,
        #[source]
        source: std::io::Error,
    },

    #[error("读取本地监听地址失败: {0}")]
    LocalAddrFailed(#[source] std::io::Error),

    #[error("服务端 Ed25519 身份密钥初始化失败: {0}")]
    IdentityInitFailed(String),
}

/// Configuration for `PiranhaTcpServer`.
#[derive(Debug, Clone)]
pub struct ServerConfig {
    pub bind_addr: String,
    pub node_name: String,
    pub magic_timeout: Duration,
    pub handshake_timeout: Duration,
    pub login_timeout: Duration,
    pub idle_read_timeout: Duration,
    pub max_connections: usize,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            bind_addr: DEFAULT_BIND_ADDR.to_string(),
            node_name: DEFAULT_NODE_NAME.to_string(),
            magic_timeout: DEFAULT_MAGIC_TIMEOUT,
            handshake_timeout: DEFAULT_HANDSHAKE_TIMEOUT,
            login_timeout: DEFAULT_LOGIN_TIMEOUT,
            idle_read_timeout: DEFAULT_IDLE_READ_TIMEOUT,
            max_connections: 256,
        }
    }
}

impl ServerConfig {
    /// Creates a `ServerConfig` with explicit `bind_addr` and `node_name`.
    pub fn new(bind_addr: impl Into<String>, node_name: impl Into<String>) -> Self {
        Self {
            bind_addr: bind_addr.into(),
            node_name: node_name.into(),
            ..Self::default()
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct RadarSubscription {
    subscribed: bool,
    filter_st: bool,
    velocity_window_secs: u16,
}

impl Default for RadarSubscription {
    fn default() -> Self {
        Self {
            subscribed: false,
            filter_st: true,
            velocity_window_secs: 60,
        }
    }
}

struct ActiveSessionEntry {
    session_id: String,
    username: String,
    device_name: String,
    remote_ip: String,
    connected_at_ms: i64,
    credential_generation: u64,
    latency_ms: Arc<AtomicU32>,
    kick_tx: watch::Sender<bool>,
}

impl ActiveSessionEntry {
    fn snapshot_info(&self) -> SessionClientInfo {
        SessionClientInfo {
            session_id: self.session_id.clone(),
            username: self.username.clone(),
            device_name: self.device_name.clone(),
            remote_ip: self.remote_ip.clone(),
            connected_at_ms: self.connected_at_ms,
            latency_ms: self.latency_ms.load(Ordering::Relaxed).max(1),
        }
    }
}

struct HostTelemetrySampler {
    system: System,
    disks: Disks,
    last_refresh: Instant,
    cached: (f32, u64, u64, f32),
}

impl HostTelemetrySampler {
    fn new() -> Self {
        let refresh_kind = RefreshKind::new()
            .with_cpu(CpuRefreshKind::everything())
            .with_memory(MemoryRefreshKind::everything());
        let mut system = System::new_with_specifics(refresh_kind);
        system.refresh_cpu_usage();
        system.refresh_memory();
        let disks = Disks::new_with_refreshed_list();
        let initial = compute_metrics(&system, &disks);
        Self {
            system,
            disks,
            last_refresh: Instant::now()
                .checked_sub(TELEMETRY_MIN_REFRESH_INTERVAL)
                .unwrap_or_else(Instant::now),
            cached: initial,
        }
    }

    fn sample(&mut self) -> (f32, u64, u64, f32) {
        if self.last_refresh.elapsed() >= TELEMETRY_MIN_REFRESH_INTERVAL {
            self.system.refresh_cpu_usage();
            self.system.refresh_memory();
            self.disks.refresh();
            self.cached = compute_metrics(&self.system, &self.disks);
            self.last_refresh = Instant::now();
        }
        self.cached
    }
}

fn compute_metrics(system: &System, disks: &Disks) -> (f32, u64, u64, f32) {
    let cpu_pct = system.global_cpu_usage().clamp(0.0, 100.0);
    let total_mb = (system.total_memory() / (1024 * 1024)).max(1);
    let used_mb = (system.used_memory() / (1024 * 1024)).min(total_mb);

    let cwd = std::env::current_dir().ok();
    let best_avail_bytes = select_relevant_disk_free_bytes(disks, cwd.as_deref());
    let disk_free_gb = (best_avail_bytes as f64 / (1024.0 * 1024.0 * 1024.0)) as f32;
    (cpu_pct, used_mb, total_mb, disk_free_gb.max(0.0))
}

fn select_relevant_disk_free_bytes(disks: &Disks, cwd: Option<&Path>) -> u64 {
    if let Some(dir) = cwd {
        let mut best_match: Option<(usize, u64)> = None;
        for disk in disks.list() {
            let mount = disk.mount_point();
            if dir.starts_with(mount) {
                let depth = mount.as_os_str().len();
                if best_match.map_or(true, |(best_depth, _)| depth > best_depth) {
                    best_match = Some((depth, disk.available_space()));
                }
            }
        }
        if let Some((_, avail)) = best_match {
            return avail;
        }
    }
    disks
        .list()
        .iter()
        .map(|d| d.available_space())
        .max()
        .unwrap_or(0)
}

struct SharedServerContext {
    config: ServerConfig,
    runtime: CoreEngineRuntime,
    auth: Arc<AuthManager>,
    identity: Arc<ServerIdentityKeypair>,
    sessions: RwLock<HashMap<String, ActiveSessionEntry>>,
    /// Serializes session registration & privileged mutations (read lock) against credential
    /// rotation & old-generation revocation (write lock) (`R1`).
    credential_rotation_gate: Arc<AsyncRwLock<()>>,
    telemetry: Mutex<HostTelemetrySampler>,
    started_at: Instant,
    session_seq: AtomicU64,
    conn_limiter: Arc<Semaphore>,
    pre_auth_per_ip: Mutex<HashMap<IpAddr, usize>>,
    ciphertext_budget: Arc<Semaphore>,
    auth_work_limiter: Arc<Semaphore>,
    codec_work_limiter: Arc<Semaphore>,
    global_export_budget: Arc<Semaphore>,
    global_export_concurrency: Arc<Semaphore>,
    ths_sync_lock: Arc<Semaphore>,
}

/// Outbound reply carrying its per-session & optional global byte-budget permits until written (`M7`).
struct QueuedOutboundReply {
    envelope: ServerEnvelope,
    _session_budget_permit: OwnedSemaphorePermit,
    _global_export_permit: Option<OwnedSemaphorePermit>,
}

fn estimate_server_envelope_bytes(envelope: &ServerEnvelope) -> usize {
    match envelope {
        ServerEnvelope::AdminReply {
            response: AdminResponse::ReplayExportPayload { zstd_blob, .. },
            ..
        } => zstd_blob.len().saturating_add(1024),
        ServerEnvelope::AdminReply {
            response: AdminResponse::Overview(ov),
            ..
        } => (8usize * 1024)
            .saturating_add(ov.sessions.len().saturating_mul(256))
            .saturating_add(ov.replay_days.len().saturating_mul(96))
            .saturating_add(ov.recent_logs.len().saturating_mul(320)),
        ServerEnvelope::RadarPush(frame) => (16usize * 1024)
            .saturating_add(frame.velocity_stocks.len().saturating_mul(512))
            .saturating_add(frame.seal_stocks.len().saturating_mul(512))
            .saturating_add(frame.limit_up_cards.len().saturating_mul(1024))
            .saturating_add(frame.regulatory_watch.len().saturating_mul(512)),
        ServerEnvelope::TimeMachineFrameReply { frame: Some(frame), .. } => (16usize * 1024)
            .saturating_add(frame.velocity_stocks.len().saturating_mul(512))
            .saturating_add(frame.limit_up_cards.len().saturating_mul(1024)),
        ServerEnvelope::TimeMachineDaysReply { days, .. } => {
            1024usize.saturating_add(days.len().saturating_mul(96))
        }
        ServerEnvelope::StockInspectorReply { detail: Some(_), .. } => 24 * 1024,
        _ => 4 * 1024,
    }
}

struct PreAuthIpGuard {
    ctx: Arc<SharedServerContext>,
    ip: IpAddr,
    released: bool,
}

impl PreAuthIpGuard {
    fn try_acquire(ctx: Arc<SharedServerContext>, ip: IpAddr) -> Option<Self> {
        let mut map = match ctx.pre_auth_per_ip.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        let count = map.entry(ip).or_insert(0);
        if *count >= MAX_PRE_AUTH_PER_IP {
            return None;
        }
        *count += 1;
        drop(map);
        Some(Self {
            ctx,
            ip,
            released: false,
        })
    }

    fn release(mut self) {
        self.decrement();
    }

    fn decrement(&mut self) {
        if self.released {
            return;
        }
        self.released = true;
        let mut map = match self.ctx.pre_auth_per_ip.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        if let Some(count) = map.get_mut(&self.ip) {
            if *count <= 1 {
                map.remove(&self.ip);
            } else {
                *count -= 1;
            }
        }
    }
}

impl Drop for PreAuthIpGuard {
    fn drop(&mut self) {
        self.decrement();
    }
}

impl SharedServerContext {
    fn read_sessions(&self) -> RwLockReadGuard<'_, HashMap<String, ActiveSessionEntry>> {
        match self.sessions.read() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        }
    }

    fn write_sessions(&self) -> RwLockWriteGuard<'_, HashMap<String, ActiveSessionEntry>> {
        match self.sessions.write() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        }
    }

    fn lock_telemetry(&self) -> MutexGuard<'_, HostTelemetrySampler> {
        match self.telemetry.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        }
    }

    fn snapshot_sessions(&self) -> Vec<SessionClientInfo> {
        let guard = self.read_sessions();
        let mut list: Vec<SessionClientInfo> =
            guard.values().map(ActiveSessionEntry::snapshot_info).collect();
        list.sort_by(|a, b| {
            a.connected_at_ms
                .cmp(&b.connected_at_ms)
                .then_with(|| a.session_id.cmp(&b.session_id))
        });
        list
    }

    fn next_session_id(&self) -> String {
        let n = self.session_seq.fetch_add(1, Ordering::Relaxed) + 1;
        let mut rand4 = [0u8; 4];
        OsRng.fill_bytes(&mut rand4);
        let suffix = u32::from_be_bytes(rand4);
        format!("sess-{n:04}-{suffix:08x}")
    }
}

/// Zero-WebUI, Zero-HTTP `PRNH` encrypted binary TCP server handle.
pub struct PiranhaTcpServer {
    local_addr: SocketAddr,
    ctx: Arc<SharedServerContext>,
    shutdown_tx: watch::Sender<bool>,
    accept_handle: Mutex<Option<JoinHandle<()>>>,
}

impl PiranhaTcpServer {
    /// Binds the TCP listener, loads or persists the server's Ed25519 identity keypair in
    /// `runtime.storage()`, and spawns the asynchronous `PRNH` accept loop.
    pub async fn bind(
        config: ServerConfig,
        runtime: CoreEngineRuntime,
        auth: Arc<AuthManager>,
    ) -> Result<Self, ServerError> {
        let identity = load_or_init_server_identity(runtime.storage())
            .map_err(|e| ServerError::IdentityInitFailed(e.to_string()))?;
        Self::bind_with_identity(config, runtime, auth, Arc::new(identity)).await
    }

    /// Binds the TCP listener with an explicit Ed25519 `ServerIdentityKeypair`.
    pub async fn bind_with_identity(
        config: ServerConfig,
        runtime: CoreEngineRuntime,
        auth: Arc<AuthManager>,
        identity: Arc<ServerIdentityKeypair>,
    ) -> Result<Self, ServerError> {
        let listener = TcpListener::bind(&config.bind_addr)
            .await
            .map_err(|source| ServerError::BindFailed {
                addr: config.bind_addr.clone(),
                source,
            })?;
        let local_addr = listener
            .local_addr()
            .map_err(ServerError::LocalAddrFailed)?;

        let max_conns = config.max_connections.max(1);
        let ctx = Arc::new(SharedServerContext {
            config,
            runtime,
            auth,
            identity,
            sessions: RwLock::new(HashMap::new()),
            credential_rotation_gate: Arc::new(AsyncRwLock::new(())),
            telemetry: Mutex::new(HostTelemetrySampler::new()),
            started_at: Instant::now(),
            session_seq: AtomicU64::new(0),
            conn_limiter: Arc::new(Semaphore::new(max_conns)),
            pre_auth_per_ip: Mutex::new(HashMap::new()),
            ciphertext_budget: Arc::new(Semaphore::new(MAX_INFLIGHT_CIPHERTEXT_BYTES)),
            auth_work_limiter: Arc::new(Semaphore::new(MAX_CONCURRENT_AUTH_WORK)),
            codec_work_limiter: Arc::new(Semaphore::new(MAX_CONCURRENT_CODEC_WORK)),
            global_export_budget: Arc::new(Semaphore::new(MAX_GLOBAL_EXPORT_BYTES)),
            global_export_concurrency: Arc::new(Semaphore::new(MAX_CONCURRENT_GLOBAL_EXPORTS)),
            ths_sync_lock: Arc::new(Semaphore::new(1)),
        });

        let (shutdown_tx, mut shutdown_rx) = watch::channel(false);
        let accept_ctx = ctx.clone();

        let accept_handle = tokio::spawn(async move {
            loop {
                tokio::select! {
                    changed = shutdown_rx.changed() => {
                        if changed.is_err() || *shutdown_rx.borrow() {
                            break;
                        }
                    }
                    accept_res = listener.accept() => {
                        match accept_res {
                            Ok((stream, peer_addr)) => {
                                let _ = stream.set_nodelay(true);
                                let Ok(permit) = accept_ctx.conn_limiter.clone().try_acquire_owned() else {
                                    drop(stream);
                                    continue;
                                };
                                let conn_ctx = accept_ctx.clone();
                                let conn_shutdown = shutdown_rx.clone();
                                tokio::spawn(async move {
                                    let _permit = permit;
                                    handle_connection(stream, peer_addr, conn_ctx, conn_shutdown).await;
                                });
                            }
                            Err(_) => {
                                tokio::time::sleep(Duration::from_millis(20)).await;
                            }
                        }
                    }
                }
            }
        });

        Ok(Self {
            local_addr,
            ctx,
            shutdown_tx,
            accept_handle: Mutex::new(Some(accept_handle)),
        })
    }

    /// Returns the bound `SocketAddr` (useful when binding `127.0.0.1:0` in ephemeral tests).
    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    /// Returns the public SHA-256 hex fingerprint of the server's persistent Ed25519 identity key.
    pub fn server_fingerprint(&self) -> String {
        self.ctx.identity.fingerprint_hex()
    }

    /// Returns the 32-byte public Ed25519 verifying key of the server.
    pub fn server_identity_pub(&self) -> [u8; 32] {
        self.ctx.identity.public_key_bytes()
    }

    /// Returns the number of currently authenticated active client sessions.
    pub fn active_session_count(&self) -> usize {
        self.ctx.read_sessions().len()
    }

    /// Returns a reference to the server's `AuthManager`.
    pub fn auth(&self) -> &Arc<AuthManager> {
        &self.ctx.auth
    }

    /// Returns a reference to the server's `CoreEngineRuntime`.
    pub fn runtime(&self) -> &CoreEngineRuntime {
        &self.ctx.runtime
    }

    /// Runs daily THS concept synchronization at most once per trading day (after static dict sync).
    pub async fn maybe_sync_ths_concepts_daily(&self, today: &str) {
        let Ok(permit) = self.ctx.ths_sync_lock.clone().try_acquire_owned() else {
            return;
        };
        let _permit = permit;
        let Ok((_, status)) = self.ctx.runtime.storage().load_static_dict() else {
            return;
        };
        if status.last_sync_date != today {
            return;
        }
        if self
            .ctx
            .runtime
            .storage()
            .should_resync_ths_concepts_today(today)
            .unwrap_or(false)
        {
            run_ths_concept_sync_for_runtime(&self.ctx.runtime, false).await;
        }
    }

    /// Gracefully stops accepting new connections, closes active sessions, and awaits listener exit.
    pub async fn shutdown(&self) {
        let _ = self.shutdown_tx.send(true);
        let kicks: Vec<watch::Sender<bool>> = {
            let mut sessions = self.ctx.write_sessions();
            sessions.drain().map(|(_, s)| s.kick_tx).collect()
        };
        for kick in kicks {
            let _ = kick.send(true);
        }
        let handle_opt = match self.accept_handle.lock() {
            Ok(mut g) => g.take(),
            Err(poisoned) => poisoned.into_inner().take(),
        };
        if let Some(handle) = handle_opt {
            let _ = handle.await;
        }
    }
}

#[derive(Debug)]
enum SessionWireError {
    Io,
    Wire,
    SeqOverflow,
}

impl From<std::io::Error> for SessionWireError {
    fn from(_: std::io::Error) -> Self {
        Self::Io
    }
}

impl From<WireError> for SessionWireError {
    fn from(_: WireError) -> Self {
        Self::Wire
    }
}

async fn handle_connection(
    mut stream: TcpStream,
    peer_addr: SocketAddr,
    ctx: Arc<SharedServerContext>,
    mut server_shutdown_rx: watch::Receiver<bool>,
) {
    let peer_ip = canonical_socket_ip(peer_addr.ip());

    // H3 Early Banned-IP Gate: silently drop already-banned IPs BEFORE spending any X25519/Argon2 CPU.
    if ctx.auth.is_ip_banned(peer_ip, now_epoch_ms()).is_some() {
        drop(stream);
        return;
    }

    // H2 Per-IP Pre-Auth Concurrency Gate: cap unauthenticated connections per IP at MAX_PRE_AUTH_PER_IP.
    let Some(pre_auth_guard) = PreAuthIpGuard::try_acquire(ctx.clone(), peer_ip) else {
        drop(stream);
        return;
    };

    // Phase 1: Zero-HTTP / Zero-WebUI Anti-Probe Gate (3000ms timeout, 0 response bytes on failure).
    let mut magic4 = [0u8; 4];
    let magic_read = tokio::select! {
        _ = server_shutdown_rx.changed() => return,
        res = tokio::time::timeout(ctx.config.magic_timeout, stream.read_exact(&mut magic4)) => res,
    };
    match magic_read {
        Ok(Ok(_)) => {}
        Ok(Err(_)) | Err(_) => {
            drop(stream);
            return;
        }
    }

    if verify_magic_prefix(&magic4).is_err() {
        let probe_kind = classify_probe_prefix(&magic4);
        ctx.runtime.log_audit(
            "WARN",
            format!("拦截非PRNH探测包 ({probe_kind}) 来源 {peer_ip}，已静默丢弃"),
        );
        // Close with clean 0-byte TCP FIN (draining buffered probe bytes so the kernel
        // emits clean EOF `Ok(0)` rather than `ECONNRESET` while sending 0 payload bytes).
        silent_zero_byte_close(stream).await;
        return;
    }

    // Re-check banned IP after magic gate in case a ban took effect concurrently.
    if ctx.auth.is_ip_banned(peer_ip, now_epoch_ms()).is_some() {
        silent_zero_byte_close(stream).await;
        return;
    }

    // Phase 2: Authenticated Ephemeral X25519 + Ed25519 Handshake (`ClientHello` -> `ServerChallenge`, 5s timeout).
    let handshake_res = tokio::time::timeout(ctx.config.handshake_timeout, async {
        let mut header8 = [0u8; HANDSHAKE_HEADER_LEN];
        header8[..4].copy_from_slice(&magic4);
        stream.read_exact(&mut header8[4..HANDSHAKE_HEADER_LEN]).await?;
        let (kind, payload_len) = decode_handshake_header(&header8)?;
        if kind != HandshakePacketKind::ClientHello {
            return Err(SessionWireError::Wire);
        }
        let mut payload = vec![0u8; payload_len];
        stream.read_exact(&mut payload).await?;
        let hello = decode_handshake_payload(kind, &payload)?;
        let (challenge, session_cipher) =
            ServerHandshake::respond(ctx.identity.signing_key(), &hello)?;
        let challenge_bytes = encode_handshake_packet(&challenge);
        stream.write_all(&challenge_bytes).await?;
        stream.flush().await?;
        Ok::<_, SessionWireError>(session_cipher)
    })
    .await;

    let session_cipher = match handshake_res {
        Ok(Ok(cipher)) => cipher,
        Ok(Err(_)) | Err(_) => {
            ctx.runtime.log_audit(
                "WARN",
                format!("来源 {peer_ip} PRNH X25519 握手异常或超时，已断开连接"),
            );
            silent_zero_byte_close(stream).await;
            return;
        }
    };

    let (tx_cipher_raw, rx_cipher_raw) = session_cipher.split();
    let tx_cipher = Arc::new(tx_cipher_raw);
    let rx_cipher = Arc::new(rx_cipher_raw);
    let (mut reader, mut writer) = stream.into_split();
    let mut rx_seq: u64 = 1;
    let mut tx_seq: u64 = 1;

    // Phase 3: Mandatory First-Frame Argon2id Login Gate (H2 strict 8 KiB ciphertext / 16 KiB inflated cap).
    let first_frame = match tokio::time::timeout(
        ctx.config.login_timeout,
        read_encrypted_envelope_bounded(
            &mut reader,
            &rx_cipher,
            &mut rx_seq,
            MAX_PRE_AUTH_FRAME_LEN,
            MAX_PRE_AUTH_DECOMPRESSED_LEN,
            &ctx.ciphertext_budget,
            &ctx.codec_work_limiter,
        ),
    )
    .await
    {
        Ok(Ok(env)) => env,
        Ok(Err(_)) | Err(_) => {
            let _ = writer.shutdown().await;
            return;
        }
    };

    let (username, password, device_name) = match first_frame {
        ClientEnvelope::Login {
            username,
            password,
            device_name,
        } => (username, password, device_name),
        _ => {
            ctx.runtime.log_audit(
                "WARN",
                format!("来源 {peer_ip} 未鉴权提前发送业务帧，已拒绝并断开"),
            );
            let err_env = ServerEnvelope::AuthErr {
                code: AuthErrorCode::Unauthorized,
                message: "未登录会话禁止访问，首帧必须为 Login".to_string(),
            };
            let _ = write_encrypted_envelope(
                &mut writer,
                &tx_cipher,
                &mut tx_seq,
                &err_env,
                &ctx.codec_work_limiter,
            )
            .await;
            let _ = writer.shutdown().await;
            return;
        }
    };

    // H3: Gate Argon2id verification behind bounded Semaphore (4 permits, 1500ms timeout) and run in spawn_blocking!
    let auth_permit = match tokio::time::timeout(
        AUTH_WORK_ACQUIRE_TIMEOUT,
        ctx.auth_work_limiter.clone().acquire_owned(),
    )
    .await
    {
        Ok(Ok(permit)) => permit,
        Ok(Err(_)) | Err(_) => {
            let err_env = ServerEnvelope::AuthErr {
                code: AuthErrorCode::Unauthorized,
                message: "服务端鉴权队列繁忙，请稍后重试".to_string(),
            };
            let _ = write_encrypted_envelope(
                &mut writer,
                &tx_cipher,
                &mut tx_seq,
                &err_env,
                &ctx.codec_work_limiter,
            )
            .await;
            let _ = writer.shutdown().await;
            return;
        }
    };

    let now_ms = now_epoch_ms();
    let auth_clone = ctx.auth.clone();
    let user_for_verify = username.clone();
    let verify_join = tokio::task::spawn_blocking(move || {
        let _permit = auth_permit;
        let res = auth_clone.verify_login(peer_ip, &user_for_verify, &password, now_ms);
        drop(password);
        res
    })
    .await;

    let verify_result = match verify_join {
        Ok(res) => res,
        Err(_) => {
            let err_env = ServerEnvelope::AuthErr {
                code: AuthErrorCode::Unauthorized,
                message: "鉴权工作线程异常，请重试".to_string(),
            };
            let _ = write_encrypted_envelope(
                &mut writer,
                &tx_cipher,
                &mut tx_seq,
                &err_env,
                &ctx.codec_work_limiter,
            )
            .await;
            let _ = writer.shutdown().await;
            return;
        }
    };

    let verified_gen = match verify_result {
        Ok(gen_epoch) => gen_epoch,
        Err(failure) => {
            let (code, msg) = match failure {
                AuthFailure::IpTemporarilyBanned { remaining_secs } => {
                    ctx.runtime.log_audit(
                        "WARN",
                        format!("拦截已临时封禁 IP {peer_ip} 登录尝试（剩余 {remaining_secs} 秒）"),
                    );
                    (
                        AuthErrorCode::IpTemporarilyBanned,
                        format!("登录失败次数过多，当前 IP 已临时封禁（剩余 {remaining_secs} 秒）"),
                    )
                }
                AuthFailure::InvalidCredentials { attempts_remaining } => {
                    let safe_user = sanitize_display_label(&username, 32, "unknown");
                    ctx.runtime.log_audit(
                        "WARN",
                        format!(
                            "来源 {peer_ip} 登录鉴权失败（账号 `{safe_user}`，剩余 {attempts_remaining} 次机会）"
                        ),
                    );
                    (
                        AuthErrorCode::InvalidCredentials,
                        format!("管理员账号或口令错误（剩余 {attempts_remaining} 次尝试机会）"),
                    )
                }
            };
            let err_env = ServerEnvelope::AuthErr { code, message: msg };
            let _ = write_encrypted_envelope(
                &mut writer,
                &tx_cipher,
                &mut tx_seq,
                &err_env,
                &ctx.codec_work_limiter,
            )
            .await;
            let _ = writer.shutdown().await;
            return;
        }
    };

    // Login succeeded -> release pre-auth per-IP slot immediately!
    pre_auth_guard.release();

    let session_id = ctx.next_session_id();
    let clean_user = sanitize_display_label(&username, 64, "admin");
    let clean_device = sanitize_display_label(&device_name, 64, "Piranha-Desktop");
    let latency_ms = Arc::new(AtomicU32::new(1));
    let (kick_tx, kick_rx) = watch::channel(false);

    // R1: Serialize session registration against password rotation! Reject if the verified
    // credential generation was superseded while Argon2id was executing.
    {
        let _reg_guard = ctx.credential_rotation_gate.read().await;
        if verified_gen != ctx.auth.credential_generation() {
            ctx.runtime.log_audit(
                "WARN",
                format!(
                    "拒绝并发旧口令会话注册: ip={peer_ip}, verified_gen={verified_gen}, active_gen={}",
                    ctx.auth.credential_generation()
                ),
            );
            let err_env = ServerEnvelope::AuthErr {
                code: AuthErrorCode::Unauthorized,
                message: "管理员凭据已发生轮换，请使用新凭据重新登录".to_string(),
            };
            let _ = write_encrypted_envelope(
                &mut writer,
                &tx_cipher,
                &mut tx_seq,
                &err_env,
                &ctx.codec_work_limiter,
            )
            .await;
            let _ = writer.shutdown().await;
            return;
        }

        let mut sessions = ctx.write_sessions();
        sessions.insert(
            session_id.clone(),
            ActiveSessionEntry {
                session_id: session_id.clone(),
                username: clean_user.clone(),
                device_name: clean_device.clone(),
                remote_ip: peer_ip.to_string(),
                connected_at_ms: now_ms,
                credential_generation: verified_gen,
                latency_ms: latency_ms.clone(),
                kick_tx,
            },
        );
    }

    let auth_ok = ServerEnvelope::AuthOk {
        session_id: session_id.clone(),
        server_version: env!("CARGO_PKG_VERSION").to_string(),
        node_name: ctx.config.node_name.clone(),
    };
    if write_encrypted_envelope(
        &mut writer,
        &tx_cipher,
        &mut tx_seq,
        &auth_ok,
        &ctx.codec_work_limiter,
    )
    .await
    .is_err()
    {
        ctx.write_sessions().remove(&session_id);
        let _ = writer.shutdown().await;
        return;
    }

    ctx.runtime.log_audit(
        "INFO",
        format!(
            "终端会话上线: session={session_id}, user={clean_user}, device={clean_device}, ip={peer_ip}"
        ),
    );

    // Phase 4: Authenticated Full-Duplex Session Loop (Strict Single-Owner `tx_seq` Writer Task).
    let (reply_tx, reply_rx) = mpsc::channel::<QueuedOutboundReply>(SESSION_REPLY_QUEUE_CAP);
    let session_outbound_budget = Arc::new(Semaphore::new(MAX_SESSION_OUTBOUND_QUEUE_BYTES));
    let (sub_tx, sub_rx) = watch::channel(RadarSubscription::default());
    let (close_tx, close_rx) = watch::channel(false);

    let writer_fut = run_session_writer(
        writer,
        tx_cipher,
        tx_seq,
        ctx.codec_work_limiter.clone(),
        reply_rx,
        sub_rx,
        ctx.runtime.subscribe_frames(),
        kick_rx.clone(),
        server_shutdown_rx.clone(),
        close_tx.clone(),
        close_rx.clone(),
        latency_ms.clone(),
        ctx.config.node_name.clone(),
    );

    let reader_fut = run_session_reader(
        reader,
        rx_cipher,
        rx_seq,
        session_id.clone(),
        clean_device.clone(),
        verified_gen,
        ctx.clone(),
        reply_tx,
        session_outbound_budget,
        sub_tx,
        kick_rx,
        server_shutdown_rx,
        close_tx,
        close_rx,
        latency_ms,
    );

    tokio::join!(reader_fut, writer_fut);

    let removed = ctx.write_sessions().remove(&session_id);
    if removed.is_some() {
        ctx.runtime.log_audit(
            "INFO",
            format!("终端会话下线: session={session_id}, device={clean_device}, ip={peer_ip}"),
        );
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_session_writer(
    mut writer: OwnedWriteHalf,
    tx_cipher: Arc<DirectionalCipher>,
    mut tx_seq: u64,
    codec_work_limiter: Arc<Semaphore>,
    mut reply_rx: mpsc::Receiver<QueuedOutboundReply>,
    mut sub_rx: watch::Receiver<RadarSubscription>,
    mut radar_rx: broadcast::Receiver<RadarFrame>,
    mut kick_rx: watch::Receiver<bool>,
    mut server_shutdown_rx: watch::Receiver<bool>,
    close_tx: watch::Sender<bool>,
    mut close_rx: watch::Receiver<bool>,
    latency_ms: Arc<AtomicU32>,
    node_name: String,
) {
    let mut sub_state = *sub_rx.borrow_and_update();
    let mut kick_rx_open = true;

    loop {
        if *kick_rx.borrow() {
            let kicked_msg = ServerEnvelope::AuthErr {
                code: AuthErrorCode::SessionKicked,
                message: "当前会话已被管理员强制断开".to_string(),
            };
            let _ = write_encrypted_envelope(
                &mut writer,
                &tx_cipher,
                &mut tx_seq,
                &kicked_msg,
                &codec_work_limiter,
            )
            .await;
            break;
        }
        if *server_shutdown_rx.borrow() || *close_rx.borrow() {
            break;
        }

        tokio::select! {
            biased;

            changed = kick_rx.changed(), if kick_rx_open => {
                if *kick_rx.borrow() {
                    let kicked_msg = ServerEnvelope::AuthErr {
                        code: AuthErrorCode::SessionKicked,
                        message: "当前会话已被管理员强制断开".to_string(),
                    };
                    let _ = write_encrypted_envelope(
                        &mut writer,
                        &tx_cipher,
                        &mut tx_seq,
                        &kicked_msg,
                        &codec_work_limiter,
                    )
                    .await;
                    break;
                }
                if changed.is_err() {
                    // Sender dropped without setting `true` (e.g. graceful self-revocation after
                    // ChangePassword); stop polling kick_rx and allow queued replies to drain cleanly.
                    kick_rx_open = false;
                }
            }
            changed = server_shutdown_rx.changed() => {
                if changed.is_err() || *server_shutdown_rx.borrow() {
                    break;
                }
            }
            changed = close_rx.changed() => {
                if changed.is_err() || *close_rx.borrow() {
                    break;
                }
            }
            maybe_reply = reply_rx.recv() => {
                match maybe_reply {
                    Some(queued) => {
                        let write_res = write_encrypted_envelope(
                            &mut writer,
                            &tx_cipher,
                            &mut tx_seq,
                            &queued.envelope,
                            &codec_work_limiter,
                        )
                        .await;
                        // Release session & global byte permits ONLY after transmission completes (`M7`).
                        drop(queued);
                        if write_res.is_err() {
                            break;
                        }
                    }
                    None => break,
                }
            }
            changed = sub_rx.changed() => {
                if changed.is_err() {
                    break;
                }
                sub_state = *sub_rx.borrow_and_update();
            }
            radar_res = radar_rx.recv(), if sub_state.subscribed => {
                match radar_res {
                    Ok(frame) => {
                        let rtt = latency_ms.load(Ordering::Relaxed).max(1);
                        let tailored = stamp_frame_for_session(frame, sub_state, rtt, &node_name);
                        let push_env = ServerEnvelope::RadarPush(Box::new(tailored));
                        if write_encrypted_envelope(
                            &mut writer,
                            &tx_cipher,
                            &mut tx_seq,
                            &push_env,
                            &codec_work_limiter,
                        )
                        .await
                        .is_err()
                        {
                            break;
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
        }
    }

    let _ = close_tx.send(true);
    let _ = writer.shutdown().await;
}

#[allow(clippy::too_many_arguments)]
async fn run_session_reader(
    mut reader: OwnedReadHalf,
    rx_cipher: Arc<DirectionalCipher>,
    mut rx_seq: u64,
    session_id: String,
    device_name: String,
    session_cred_gen: u64,
    ctx: Arc<SharedServerContext>,
    reply_tx: mpsc::Sender<QueuedOutboundReply>,
    session_outbound_budget: Arc<Semaphore>,
    sub_tx: watch::Sender<RadarSubscription>,
    mut kick_rx: watch::Receiver<bool>,
    mut server_shutdown_rx: watch::Receiver<bool>,
    close_tx: watch::Sender<bool>,
    mut close_rx: watch::Receiver<bool>,
    latency_ms: Arc<AtomicU32>,
) {
    // M7: Gate concurrent ExportReplayDay RPCs to 1 in-flight per session.
    let export_limiter = Arc::new(Semaphore::new(1));
    let mut graceful_drain_on_exit = false;

    loop {
        if *kick_rx.borrow() || *server_shutdown_rx.borrow() || *close_rx.borrow() {
            break;
        }

        let read_res = tokio::select! {
            _ = kick_rx.changed() => break,
            _ = server_shutdown_rx.changed() => break,
            _ = close_rx.changed() => break,
            res = tokio::time::timeout(
                ctx.config.idle_read_timeout,
                read_encrypted_envelope_bounded(
                    &mut reader,
                    &rx_cipher,
                    &mut rx_seq,
                    MAX_FRAME_LEN,
                    MAX_DECOMPRESSED_LEN,
                    &ctx.ciphertext_budget,
                    &ctx.codec_work_limiter,
                ),
            ) => res,
        };

        let envelope = match read_res {
            Ok(Ok(env)) => env,
            Ok(Err(_)) | Err(_) => break,
        };

        let mut revoke_self_after_reply = false;
        let mut global_export_permit: Option<OwnedSemaphorePermit> = None;

        let maybe_reply = match envelope {
            ClientEnvelope::SubscribeRadar {
                filter_st,
                velocity_window_secs,
            } => {
                let sub = RadarSubscription {
                    subscribed: true,
                    filter_st,
                    velocity_window_secs,
                };
                let _ = sub_tx.send(sub);
                ctx.runtime.latest_frame().map(|latest| {
                    let rtt = latency_ms.load(Ordering::Relaxed).max(1);
                    let tailored =
                        stamp_frame_for_session(latest, sub, rtt, &ctx.config.node_name);
                    ServerEnvelope::RadarPush(Box::new(tailored))
                })
            }
            ClientEnvelope::UnsubscribeRadar => {
                let _ = sub_tx.send(RadarSubscription {
                    subscribed: false,
                    ..RadarSubscription::default()
                });
                None
            }
            ClientEnvelope::QueryStockInspector { req_id, code } => {
                let detail = ctx.runtime.inspect_stock(&code).map(Box::new);
                Some(ServerEnvelope::StockInspectorReply { req_id, detail })
            }
            ClientEnvelope::QueryTimeMachineDays { req_id } => {
                let storage = ctx.runtime.storage().clone();
                let days = tokio::task::spawn_blocking(move || storage.list_replay_days())
                    .await
                    .ok()
                    .and_then(Result::ok)
                    .unwrap_or_default();
                Some(ServerEnvelope::TimeMachineDaysReply { req_id, days })
            }
            ClientEnvelope::QueryTimeMachineFrame {
                req_id,
                trading_date,
                time_hhmmss,
                ts_ms,
            } => {
                let runtime = ctx.runtime.clone();
                let frame = tokio::task::spawn_blocking(move || {
                    resolve_replay_query_ts_ms(&trading_date, &time_hhmmss, ts_ms)
                        .and_then(|target_ts| runtime.query_time_machine(&trading_date, target_ts))
                        .map(Box::new)
                })
                .await
                .ok()
                .flatten();
                Some(ServerEnvelope::TimeMachineFrameReply { req_id, frame })
            }
            ClientEnvelope::UploadStaticDict {
                req_id,
                sync_date,
                entries,
            } => {
                // R1: Hold rotation read-lock & re-verify authorization right before committing dict mutation.
                let _rot_read = ctx.credential_rotation_gate.read().await;
                if *kick_rx.borrow() || !is_session_authorized(&ctx, &session_id, session_cred_gen)
                {
                    revoke_self_after_reply = true;
                    Some(ServerEnvelope::StaticDictUploadReply {
                        req_id,
                        accepted_count: 0,
                        message: "当前会话已失效或已被吊销，请重新登录".to_string(),
                    })
                } else {
                    let runtime = ctx.runtime.clone();
                    let import_res = tokio::task::spawn_blocking(move || {
                        runtime.import_static_dict_entries(&sync_date, &entries)
                    })
                    .await;
                    match import_res {
                        Ok(Ok(count)) => {
                            ctx.runtime.log_audit(
                                "INFO",
                                format!(
                                    "客户端 `{device_name}` ({session_id}) 上传静态基因字典：验收 {count} 只标的"
                                ),
                            );
                            Some(ServerEnvelope::StaticDictUploadReply {
                                req_id,
                                accepted_count: count as u32,
                                message: format!("静态基因字典上传生效，共验收 {count} 只标的"),
                            })
                        }
                        Ok(Err(err)) => Some(ServerEnvelope::StaticDictUploadReply {
                            req_id,
                            accepted_count: 0,
                            message: format!("静态基因字典上传失败: {err}"),
                        }),
                        Err(_) => Some(ServerEnvelope::StaticDictUploadReply {
                            req_id,
                            accepted_count: 0,
                            message: "静态基因字典导入工作线程异常".to_string(),
                        }),
                    }
                }
            }
            ClientEnvelope::Ping { client_ts_ms } => {
                // N8: Use checked_sub to prevent signed i64 overflow on untrusted timestamps (e.g. i64::MIN).
                let server_ts_ms = now_epoch_ms();
                if let Some(delta_ms) = server_ts_ms.checked_sub(client_ts_ms) {
                    if (0..=60_000).contains(&delta_ms) {
                        let est_ms = delta_ms.clamp(1, 5_000) as u32;
                        latency_ms.store(est_ms, Ordering::Relaxed);
                    }
                }
                Some(ServerEnvelope::Pong {
                    client_ts_ms,
                    server_ts_ms,
                })
            }
            ClientEnvelope::AdminRpc { req_id, command } => {
                let (response, kick_self, export_permit) = execute_server_admin_rpc(
                    &ctx,
                    &session_id,
                    session_cred_gen,
                    &export_limiter,
                    &mut kick_rx,
                    command,
                )
                .await;
                revoke_self_after_reply = kick_self;
                global_export_permit = export_permit;
                Some(ServerEnvelope::AdminReply { req_id, response })
            }
            ClientEnvelope::Login { .. } => Some(ServerEnvelope::AuthErr {
                code: AuthErrorCode::Unauthorized,
                message: "当前会话已完成登录鉴权，无需重复发送 Login".to_string(),
            }),
        };

        if let Some(reply) = maybe_reply {
            let est_bytes = estimate_server_envelope_bytes(&reply)
                .min(MAX_SESSION_OUTBOUND_QUEUE_BYTES) as u32;
            let permit_res = tokio::time::timeout(
                OUTBOUND_BUDGET_TIMEOUT,
                session_outbound_budget
                    .clone()
                    .acquire_many_owned(est_bytes.max(1)),
            )
            .await;
            let Ok(Ok(session_permit)) = permit_res else {
                break;
            };
            let queued = QueuedOutboundReply {
                envelope: reply,
                _session_budget_permit: session_permit,
                _global_export_permit: global_export_permit,
            };
            if reply_tx.send(queued).await.is_err() {
                break;
            }
        }

        if revoke_self_after_reply {
            let kick_env = ServerEnvelope::AuthErr {
                code: AuthErrorCode::SessionKicked,
                message: "凭据代际已变更，当前旧会话已强制吊销，请使用新凭据重新登录"
                    .to_string(),
            };
            if let Ok(Ok(session_permit)) = tokio::time::timeout(
                OUTBOUND_BUDGET_TIMEOUT,
                session_outbound_budget.clone().acquire_many_owned(4 * 1024),
            )
            .await
            {
                let _ = reply_tx
                    .send(QueuedOutboundReply {
                        envelope: kick_env,
                        _session_budget_permit: session_permit,
                        _global_export_permit: None,
                    })
                    .await;
            }
            graceful_drain_on_exit = true;
            break;
        }
    }

    drop(reply_tx);
    if !graceful_drain_on_exit {
        let _ = close_tx.send(true);
    }
}

fn is_session_authorized(
    ctx: &SharedServerContext,
    session_id: &str,
    session_cred_gen: u64,
) -> bool {
    let active_gen = ctx.auth.credential_generation();
    if session_cred_gen != active_gen {
        return false;
    }
    ctx.read_sessions()
        .get(session_id)
        .is_some_and(|entry| entry.credential_generation == active_gen)
}

async fn execute_server_admin_rpc(
    ctx: &SharedServerContext,
    caller_session_id: &str,
    caller_cred_gen: u64,
    export_limiter: &Arc<Semaphore>,
    kick_rx: &mut watch::Receiver<bool>,
    command: AdminCommand,
) -> (AdminResponse, bool, Option<OwnedSemaphorePermit>) {
    // Special path for ChangePassword: takes exclusive rotation write-lock (`R1`) so no concurrent
    // login registration or other privileged mutation can cross the credential generation boundary.
    if let AdminCommand::ChangePassword {
        new_username,
        old_password,
        new_password,
    } = command
    {
        let _rot_write = ctx.credential_rotation_gate.write().await;
        if *kick_rx.borrow() || !is_session_authorized(ctx, caller_session_id, caller_cred_gen) {
            return (
                AdminResponse::Err {
                    message: "当前会话已失效或已被吊销，请重新登录".to_string(),
                },
                true,
                None,
            );
        }

        let auth_permit = match tokio::time::timeout(
            AUTH_WORK_ACQUIRE_TIMEOUT,
            ctx.auth_work_limiter.clone().acquire_owned(),
        )
        .await
        {
            Ok(Ok(permit)) => permit,
            Ok(Err(_)) | Err(_) => {
                return (
                    AdminResponse::Err {
                        message: "服务端鉴权队列繁忙，请稍后重试".to_string(),
                    },
                    false,
                    None,
                );
            }
        };

        let auth_clone = ctx.auth.clone();
        let change_join = tokio::task::spawn_blocking(move || {
            let _permit = auth_permit;
            let res = auth_clone.change_credentials(new_username, &old_password, &new_password);
            drop(old_password);
            drop(new_password);
            res
        })
        .await;

        let res = match change_join {
            Ok(r) => r,
            Err(_) => {
                return (
                    AdminResponse::Err {
                        message: "鉴权工作线程异常，改密失败".to_string(),
                    },
                    false,
                    None,
                );
            }
        };

        return match res {
            Ok(new_gen) => {
                let active_admin = ctx.auth.admin_username();
                let revoked_others: Vec<watch::Sender<bool>> = {
                    let mut sessions = ctx.write_sessions();
                    let stale_ids: Vec<String> = sessions
                        .iter()
                        .filter(|(_, entry)| entry.credential_generation < new_gen)
                        .map(|(id, _)| id.clone())
                        .collect();
                    let mut kicks = Vec::with_capacity(stale_ids.len());
                    for stale_id in stale_ids {
                        if let Some(entry) = sessions.remove(&stale_id) {
                            if stale_id != caller_session_id {
                                kicks.push(entry.kick_tx);
                            }
                        }
                    }
                    kicks
                };
                let kicked_other_count = revoked_others.len();
                for kick in revoked_others {
                    let _ = kick.send(true);
                }

                ctx.runtime.log_audit(
                    "INFO",
                    format!(
                        "会话 `{caller_session_id}` 已更新管理员凭据（账号 `{active_admin}`，代际={new_gen}，已吊销 {kicked_other_count} 个其他旧会话）"
                    ),
                );
                (
                    AdminResponse::Ok {
                        message: format!(
                            "管理员凭据已更新生效（当前账号: {active_admin}），所有旧会话已吊销，请重新登录"
                        ),
                    },
                    true,
                    None,
                )
            }
            Err(err) => {
                ctx.runtime.log_audit(
                    "WARN",
                    format!("会话 `{caller_session_id}` 修改管理员凭据被拒绝: {err}"),
                );
                (
                    AdminResponse::Err {
                        message: err.to_string(),
                    },
                    false,
                    None,
                )
            }
        };
    }

    // R1: Hold rotation read-lock across non-rotation AdminRpc authorization & execution,
    // and cancel/abort immediately if this session gets kicked while awaiting.
    let _rot_read = ctx.credential_rotation_gate.read().await;
    if *kick_rx.borrow() || !is_session_authorized(ctx, caller_session_id, caller_cred_gen) {
        return (
            AdminResponse::Err {
                message: "当前会话已失效或已被吊销，请重新登录".to_string(),
            },
            true,
            None,
        );
    }

    match command {
        AdminCommand::GetOverview => {
            let sessions = ctx.snapshot_sessions();
            let (cpu_usage_pct, mem_used_mb, mem_total_mb, disk_free_gb) =
                ctx.lock_telemetry().sample();
            let uptime_secs = ctx.started_at.elapsed().as_secs();
            let resp = match ctx
                .runtime
                .execute_admin_command(AdminCommand::GetOverview, sessions)
                .await
            {
                AdminResponse::Overview(mut ov) => {
                    ov.cpu_usage_pct = cpu_usage_pct;
                    ov.mem_used_mb = mem_used_mb;
                    ov.mem_total_mb = mem_total_mb;
                    ov.disk_free_gb = disk_free_gb;
                    ov.uptime_secs = uptime_secs;
                    AdminResponse::Overview(ov)
                }
                other => other,
            };
            (resp, false, None)
        }
        AdminCommand::KickSession { session_id } => {
            let removed = ctx.write_sessions().remove(&session_id);
            let resp = match removed {
                Some(target) => {
                    let _ = target.kick_tx.send(true);
                    ctx.runtime.log_audit(
                        "INFO",
                        format!(
                            "会话 `{caller_session_id}` 强制踢出终端 `{}` ({}, IP: {})",
                            target.session_id, target.device_name, target.remote_ip
                        ),
                    );
                    AdminResponse::Ok {
                        message: format!(
                            "已强制断开会话 {} ({})",
                            target.session_id, target.device_name
                        ),
                    }
                }
                None => AdminResponse::Err {
                    message: format!("未找到在线会话 `{session_id}`"),
                },
            };
            (resp, false, None)
        }
        AdminCommand::ClearBannedIps => {
            let cleared = ctx.auth.clear_banned_ips();
            ctx.runtime.log_audit(
                "INFO",
                format!("会话 `{caller_session_id}` 已清空 IP 封禁列表（释放 {cleared} 条记录）"),
            );
            (
                AdminResponse::Ok {
                    message: format!("已清空 IP 临时封禁与失败记录（共清理 {cleared} 条）"),
                },
                false,
                None,
            )
        }
        AdminCommand::ExportReplayDay { trading_date } => {
            // F1/M7: Acquire per-session slot, global concurrency slot, AND worst-case 12 MiB
            // global byte allowance BEFORE constructing the export blob; refund unused permits
            // once exact compressed size is known and retain the remainder until TCP write completes!
            let Ok(export_permit) = export_limiter.clone().try_acquire_owned() else {
                return (
                    AdminResponse::Err {
                        message: "当前会话已有正在进行的录像导出任务，请稍候重试".to_string(),
                    },
                    false,
                    None,
                );
            };
            let Ok(global_conc_permit) = ctx.global_export_concurrency.clone().try_acquire_owned()
            else {
                return (
                    AdminResponse::Err {
                        message: "服务端全局并发录像导出任务已满，请稍候重试".to_string(),
                    },
                    false,
                    None,
                );
            };
            let worst_case_bytes = MAX_REPLAY_EXPORT_BYTES.min(MAX_GLOBAL_EXPORT_BYTES) as u32;
            let Ok(Ok(mut reserved_global_budget)) = tokio::time::timeout(
                OUTBOUND_BUDGET_TIMEOUT,
                ctx.global_export_budget
                    .clone()
                    .acquire_many_owned(worst_case_bytes),
            )
            .await
            else {
                return (
                    AdminResponse::Err {
                        message: "服务端全局录像导出内存配额繁忙，请稍候重试".to_string(),
                    },
                    false,
                    None,
                );
            };

            let storage = ctx.runtime.storage().clone();
            let date_for_task = trading_date.clone();
            let export_join = tokio::task::spawn_blocking(move || {
                let _session_permit = export_permit;
                let _global_conc = global_conc_permit;
                storage.export_replay_day_zstd(&date_for_task)
            })
            .await;
            match export_join {
                Ok(Ok(zstd_blob)) => {
                    let actual_bytes = zstd_blob.len().clamp(1, worst_case_bytes as usize);
                    let retained_permit = reserved_global_budget
                        .split(actual_bytes)
                        .unwrap_or(reserved_global_budget);
                    (
                        AdminResponse::ReplayExportPayload {
                            trading_date,
                            zstd_blob,
                        },
                        false,
                        Some(retained_permit),
                    )
                }
                Ok(Err(e)) => (
                    AdminResponse::Err {
                        message: e.to_string(),
                    },
                    false,
                    None,
                ),
                Err(_) => (
                    AdminResponse::Err {
                        message: "录像导出工作线程异常".to_string(),
                    },
                    false,
                    None,
                ),
            }
        }
        AdminCommand::TriggerStaticSync => {
            let sessions = ctx.snapshot_sessions();
            let resp = tokio::select! {
                biased;
                _ = kick_rx.changed() => {
                    return (
                        AdminResponse::Err {
                            message: "当前会话在指令执行期间已被强制踢出".to_string(),
                        },
                        true,
                        None,
                    );
                }
                out = ctx.runtime.execute_admin_command(AdminCommand::TriggerStaticSync, sessions) => out,
            };
            if matches!(resp, AdminResponse::Ok { .. }) {
                if let Ok(permit) = ctx.ths_sync_lock.clone().try_acquire_owned() {
                    let runtime = ctx.runtime.clone();
                    tokio::spawn(async move {
                        let _permit = permit;
                        run_ths_concept_sync_for_runtime(&runtime, true).await;
                    });
                }
            }
            (resp, false, None)
        }
        AdminCommand::ChangePassword { .. } => unreachable!("handled above under exclusive write lock"),
        engine_cmd => {
            let sessions = ctx.snapshot_sessions();
            let resp = tokio::select! {
                biased;
                _ = kick_rx.changed() => {
                    return (
                        AdminResponse::Err {
                            message: "当前会话在指令执行期间已被强制踢出".to_string(),
                        },
                        true,
                        None,
                    );
                }
                out = ctx.runtime.execute_admin_command(engine_cmd, sessions) => out,
            };
            (resp, false, None)
        }
    }
}

async fn read_encrypted_envelope_bounded(
    reader: &mut OwnedReadHalf,
    rx_cipher: &Arc<DirectionalCipher>,
    rx_seq: &mut u64,
    max_frame_len: usize,
    max_decompressed_len: usize,
    ciphertext_budget: &Arc<Semaphore>,
    codec_work_limiter: &Arc<Semaphore>,
) -> Result<ClientEnvelope, SessionWireError> {
    let mut len_bytes = [0u8; 4];
    reader.read_exact(&mut len_bytes).await?;
    let frame_len = decode_frame_len_bounded(len_bytes, max_frame_len)?;
    let permit_count = u32::try_from(frame_len).map_err(|_| SessionWireError::Wire)?;
    // H2: Acquire global in-flight ciphertext byte budget BEFORE allocating frame buffer!
    let budget_permit = tokio::time::timeout(
        CIPHERTEXT_BUDGET_TIMEOUT,
        ciphertext_budget.clone().acquire_many_owned(permit_count),
    )
    .await
    .map_err(|_| SessionWireError::Io)?
    .map_err(|_| SessionWireError::Io)?;

    let mut ciphertext = vec![0u8; frame_len];
    reader.read_exact(&mut ciphertext).await?;
    let seq = *rx_seq;
    *rx_seq = rx_seq
        .checked_add(1)
        .ok_or(SessionWireError::SeqOverflow)?;

    // H3 residual: Offload AEAD decrypt + Zstd inflate + MsgPack decode to bounded blocking pool
    // while retaining the ciphertext byte budget permit until decode finishes.
    let codec_permit = tokio::time::timeout(
        CODEC_WORK_ACQUIRE_TIMEOUT,
        codec_work_limiter.clone().acquire_owned(),
    )
    .await
    .map_err(|_| SessionWireError::Io)?
    .map_err(|_| SessionWireError::Io)?;
    let cipher = rx_cipher.clone();
    let env = tokio::task::spawn_blocking(move || {
        let _budget = budget_permit;
        let _codec = codec_permit;
        cipher.decode_payload_bounded(seq, &ciphertext, max_decompressed_len)
    })
    .await
    .map_err(|_| SessionWireError::Io)??;
    Ok(env)
}

async fn write_encrypted_envelope(
    writer: &mut OwnedWriteHalf,
    tx_cipher: &Arc<DirectionalCipher>,
    tx_seq: &mut u64,
    envelope: &ServerEnvelope,
    codec_work_limiter: &Arc<Semaphore>,
) -> Result<(), SessionWireError> {
    let seq = *tx_seq;
    *tx_seq = tx_seq
        .checked_add(1)
        .ok_or(SessionWireError::SeqOverflow)?;

    // H3 residual: Offload heavy Zstd/MsgPack/AEAD frame encoding to bounded blocking workers.
    let codec_permit = tokio::time::timeout(
        CODEC_WORK_ACQUIRE_TIMEOUT,
        codec_work_limiter.clone().acquire_owned(),
    )
    .await
    .map_err(|_| SessionWireError::Io)?
    .map_err(|_| SessionWireError::Io)?;
    let cipher = tx_cipher.clone();
    let env_owned = envelope.clone();
    let encoded = tokio::task::spawn_blocking(move || {
        let _codec = codec_permit;
        cipher.encode_frame(seq, &env_owned)
    })
    .await
    .map_err(|_| SessionWireError::Io)??;

    tokio::time::timeout(SOCKET_WRITE_TIMEOUT, async {
        writer.write_all(&encoded).await?;
        writer.flush().await?;
        Ok::<(), std::io::Error>(())
    })
    .await
    .map_err(|_| SessionWireError::Io)??;
    Ok(())
}

fn stamp_frame_for_session(
    mut frame: RadarFrame,
    sub: RadarSubscription,
    latency_ms: u32,
    node_name: &str,
) -> RadarFrame {
    frame.source_badge = EngineSourceBadge::CloudConnected {
        latency_ms,
        node_name: node_name.to_string(),
    };
    if sub.filter_st {
        frame.velocity_stocks.retain(|r| !r.is_st);
        frame.seal_stocks.retain(|r| !r.is_st);
        frame.limit_up_cards.retain(|r| !r.is_st);
        frame.auction_rows.retain(|r| !r.is_st);
        frame.regulatory_watch.retain(|r| !r.is_st);
        frame.mini_hud.sealed_pool.retain(|r| !r.is_st);
        frame.mini_hud.broken_pool.retain(|r| !r.is_st);
        frame.mini_hud.retreat_pool.retain(|r| !r.is_st);
        for tier in &mut frame.board_ladder {
            tier.stocks.retain(|r| !r.is_st);
        }
        frame.board_ladder.retain(|tier| !tier.stocks.is_empty());
    }
    if matches!(sub.velocity_window_secs, 10 | 30 | 60 | 180) {
        frame.velocity_stocks.sort_by(|a, b| {
            let va = match sub.velocity_window_secs {
                10 => a.velocity_10s_pct,
                30 => a.velocity_30s_pct,
                180 => a.velocity_3m_pct,
                _ => a.velocity_1m_pct,
            };
            let vb = match sub.velocity_window_secs {
                10 => b.velocity_10s_pct,
                30 => b.velocity_30s_pct,
                180 => b.velocity_3m_pct,
                _ => b.velocity_1m_pct,
            };
            vb.total_cmp(&va).then_with(|| a.code.cmp(&b.code))
        });
    }
    frame
}

fn resolve_replay_query_ts_ms(
    trading_date: &str,
    time_hhmmss: &str,
    ts_ms: Option<i64>,
) -> Option<i64> {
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

    let trimmed_time = time_hhmmss.trim();
    if trimmed_time.is_empty() {
        return shanghai_ts_ms(year, month, day, 15, 30, 0, 999);
    }
    let parts: Vec<&str> = trimmed_time.split(':').collect();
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

fn classify_probe_prefix(magic4: &[u8; 4]) -> &'static str {
    if matches!(
        magic4,
        b"GET " | b"POST" | b"HEAD" | b"PUT " | b"HTTP" | b"OPTI" | b"DELE" | b"CONN"
    ) {
        "HTTP探测"
    } else if magic4[0] == 0x16 {
        "TLS握手探测"
    } else {
        "未知端口扫描"
    }
}

/// Closes `stream` after sending `0` application bytes (`SHUT_WR` -> clean TCP `FIN` EOF)
/// while draining up to 16 KiB of unread probe bytes from `SO_RCVBUF` so BSD/Linux TCP stacks
/// emit clean `EOF` (`0` bytes) instead of `RST`.
async fn silent_zero_byte_close(mut stream: TcpStream) {
    let mut discard = [0u8; 1024];
    let mut drained = 0usize;
    while drained < 16 * 1024 {
        match stream.try_read(&mut discard) {
            Ok(0) => break,
            Ok(n) => drained += n,
            Err(_) => break,
        }
    }
    let _ = stream.shutdown().await;
    let _ = tokio::time::timeout(Duration::from_millis(50), async {
        while drained < 16 * 1024 {
            match stream.read(&mut discard).await {
                Ok(0) | Err(_) => break,
                Ok(n) => drained += n,
            }
        }
    })
    .await;
}

fn sanitize_display_label(raw: &str, max_chars: usize, fallback: &str) -> String {
    let cleaned: String = raw
        .trim()
        .chars()
        .filter(|c| !c.is_control())
        .take(max_chars)
        .collect();
    if cleaned.is_empty() {
        fallback.to_string()
    } else {
        cleaned
    }
}

#[inline]
fn canonical_socket_ip(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V4(v4) => IpAddr::V4(v4),
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => IpAddr::V4(v4),
            None => IpAddr::V6(v6),
        },
    }
}

#[inline]
fn now_epoch_ms() -> i64 {
    Utc::now().timestamp_millis()
}

/// Runs THS concept synchronization for `runtime` and applies updated entries into SQLite + live memory.
pub async fn run_ths_concept_sync_for_runtime(runtime: &CoreEngineRuntime, force: bool) {
    let cookie = runtime.storage().load_ths_cookie().ok().flatten();
    let now_ms = now_epoch_ms();
    match sync_and_persist_ths_concepts(
        runtime.coordinator(),
        runtime.storage(),
        cookie.as_deref(),
        now_ms,
        force,
    )
    .await
    {
        Ok(ThsConceptSyncOutcome::Synced {
            updated_stocks,
            sync_date,
            entries,
        }) => {
            let rt_apply = runtime.clone();
            match tokio::task::spawn_blocking(move || {
                rt_apply.import_static_dict_entries(&sync_date, &entries)
            })
            .await
            {
                Ok(Ok(_)) => {
                    runtime.log_audit(
                        "INFO",
                        format!("同花顺概念基因库同步完成：覆盖 {updated_stocks} 只标的"),
                    );
                }
                Ok(Err(err)) => {
                    runtime.log_audit("WARN", format!("同花顺概念基因库热更新失败: {err}"));
                }
                Err(_) => {
                    runtime.log_audit("WARN", "同花顺概念基因库导入工作线程异常");
                }
            }
        }
        Ok(ThsConceptSyncOutcome::AbortedKeepExisting { reason }) => {
            runtime.log_audit(
                "WARN",
                format!("同花顺概念同步已中止（保留现有缓存）: {reason}"),
            );
        }
        Ok(
            ThsConceptSyncOutcome::SkippedAlreadySyncedToday
            | ThsConceptSyncOutcome::NoStocks
            | ThsConceptSyncOutcome::EmptyNoChange,
        ) => {}
        Err(err) => {
            runtime.log_audit("WARN", format!("同花顺概念同步异常: {err}"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use piranha_core::{
        builtin_seed_dictionary, format_shanghai_date, BoxFuture, CoreStorage, IntradayPoolMeta,
        ProviderBackend, ProviderCoordinator, ProviderError, QuoteBatchResult,
        ThsConceptSyncReport,
    };
    use piranha_proto::{StaticStockDictEntry, StockTickSnapshot, TelegraphItem};
    use std::sync::atomic::AtomicUsize;

    struct MockThsServerBackend {
        ths_calls: AtomicUsize,
    }

    impl ProviderBackend for MockThsServerBackend {
        fn probe_tdx_node<'a>(&'a self, _a: &'a str, _t: Duration) -> BoxFuture<'a, Result<u32, ProviderError>> {
            Box::pin(async { Ok(5) })
        }
        fn probe_provider<'a>(&'a self, _p: &'a str, _d: &'a str, _c: Option<&'a str>) -> BoxFuture<'a, Result<u32, ProviderError>> {
            Box::pin(async { Ok(5) })
        }
        fn fetch_quotes<'a>(&'a self, pid: &'a str, _a: &'a str, _c: &'a [String], _n: Option<&'a HashMap<String, String>>, _ts: i64) -> BoxFuture<'a, Result<QuoteBatchResult, ProviderError>> {
            Box::pin(async move {
                Ok(QuoteBatchResult {
                    provider_id: pid.to_string(),
                    ticks: Vec::<StockTickSnapshot>::new(),
                    float_caps_yi: HashMap::new(),
                })
            })
        }
        fn fetch_pools<'a>(&'a self, _p: &'a str, _d: &'a str, _c: Option<&'a str>) -> BoxFuture<'a, Result<HashMap<String, IntradayPoolMeta>, ProviderError>> {
            Box::pin(async { Ok(HashMap::new()) })
        }
        fn fetch_telegraphs<'a>(&'a self, _p: &'a str) -> BoxFuture<'a, Result<Vec<TelegraphItem>, ProviderError>> {
            Box::pin(async { Ok(Vec::new()) })
        }
        fn fetch_static_dict<'a>(&'a self, _c: Option<&'a str>) -> BoxFuture<'a, Result<Vec<StaticStockDictEntry>, ProviderError>> {
            Box::pin(async { Ok(builtin_seed_dictionary()) })
        }
        fn sync_ths_concepts<'a>(&'a self, codes: &'a [String], _c: Option<&'a str>) -> BoxFuture<'a, Result<ThsConceptSyncReport, ProviderError>> {
            Box::pin(async move {
                let n = self.ths_calls.fetch_add(1, Ordering::SeqCst) + 1;
                let mut map = HashMap::new();
                if codes.iter().any(|c| c == "000158") {
                    map.insert(
                        "000158".to_string(),
                        vec![format!("THS测试概念{n}"), "融资融券".to_string()],
                    );
                }
                Ok(ThsConceptSyncReport {
                    concepts_by_code: map,
                    total_codes: codes.len(),
                    attempted: codes.len(),
                    succeeded: 1,
                    ..Default::default()
                })
            })
        }
    }

    #[tokio::test]
    async fn server_daily_and_forced_ths_concept_sync_updates_runtime_dict_status() {
        let storage = Arc::new(CoreStorage::open_in_memory().unwrap());
        let backend = Arc::new(MockThsServerBackend {
            ths_calls: AtomicUsize::new(0),
        });
        let coordinator = Arc::new(ProviderCoordinator::with_backend(
            backend.clone(),
            Duration::from_secs(1),
        ));
        let runtime = CoreEngineRuntime::initialize_from_storage(
            storage.clone(),
            coordinator,
            EngineSourceBadge::CloudConnected {
                latency_ms: 1,
                node_name: "test".to_string(),
            },
        )
        .unwrap();
        let auth = Arc::new(
            AuthManager::new_with_credentials(storage, "admin", "InitDragon#2026").unwrap(),
        );
        let server = PiranhaTcpServer::bind(
            ServerConfig::new("127.0.0.1:0", "test"),
            runtime.clone(),
            auth,
        )
        .await
        .unwrap();

        let today = format_shanghai_date(now_epoch_ms());
        // Before today's static sync (last_sync_date == "seed-builtin"), daily THS sync does not trigger.
        server.maybe_sync_ths_concepts_daily(&today).await;
        assert_eq!(backend.ths_calls.load(Ordering::SeqCst), 0);

        // Trigger static sync (sets last_sync_date = today), then daily THS sync runs once.
        let sync_resp = runtime
            .execute_admin_command(AdminCommand::TriggerStaticSync, Vec::new())
            .await;
        assert!(matches!(sync_resp, AdminResponse::Ok { .. }));

        server.maybe_sync_ths_concepts_daily(&today).await;
        assert_eq!(backend.ths_calls.load(Ordering::SeqCst), 1);

        // Second daily call on the same day skips.
        server.maybe_sync_ths_concepts_daily(&today).await;
        assert_eq!(backend.ths_calls.load(Ordering::SeqCst), 1);

        // Verify runtime AdminOverview dict_status and stock inspector reflect THS concepts.
        let AdminResponse::Overview(ov) = runtime
            .execute_admin_command(AdminCommand::GetOverview, Vec::new())
            .await
        else {
            panic!("expected Overview");
        };
        assert_eq!(ov.dict_status.ths_concept_stock_count, 1);
        assert!(ov.dict_status.ths_concept_last_sync.starts_with(&today));
        let detail = runtime.inspect_stock("000158").unwrap();
        assert!(detail.concepts.contains(&"THS测试概念1".to_string()));
        assert!(detail.concepts.contains(&"融资融券".to_string()));

        // Forced resync updates even on same day.
        run_ths_concept_sync_for_runtime(&runtime, true).await;
        assert_eq!(backend.ths_calls.load(Ordering::SeqCst), 2);
        let detail2 = runtime.inspect_stock("000158").unwrap();
        assert!(detail2.concepts.contains(&"THS测试概念2".to_string()));

        server.shutdown().await;
    }
}
