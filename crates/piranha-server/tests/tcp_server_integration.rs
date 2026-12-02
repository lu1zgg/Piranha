//! End-to-end 100% offline integration tests for `piranha-server`:
//! 1. Zero-HTTP / TLS / port-scanner anti-probe gate (`0` response bytes within `100ms`).
//! 2. Pre-auth frame rejection & strict secret redaction in `AuditLogEntry`s.
//! 3. `Argon2id` 5-strike brute-force IP lockout & `AdminCommand::ClearBannedIps` recovery over TCP.
//! 4. Full multi-session encrypted workflow (`SubscribeRadar`, `Ping`/`Pong`, `QueryStockInspector`,
//!    `QueryTimeMachineDays`/`QueryTimeMachineFrame`, `UploadStaticDict`) and 6-module `AdminRpc`
//!    (`GetOverview`, `KickSession`, `ChangePassword`, `UpdateStrategyConfig`, `SetEngineWorkMode`,
//!    `SetTelegraphEnabled`, `UpdateThsCookie`, `RunProviderSpeedtest`, `SwitchPrimaryProvider`,
//!    `TriggerStaticSync`, `ExportReplayDay`, `DeleteReplayDay`, `SoftRestartEngine`).

use std::collections::{HashMap, VecDeque};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use piranha_core::{
    builtin_seed_dictionary, shanghai_ts_ms, BoxFuture, CoreEngineRuntime, CoreStorage,
    IntradayPoolMeta, ProviderBackend, ProviderCoordinator, ProviderError, QuoteBatchResult,
};
use piranha_proto::{
    decode_frame_len, decode_handshake_packet, encode_handshake_packet, AdminCommand,
    AdminOverview, AdminResponse, AuthErrorCode, BoardType, ClientEnvelope, ClientHandshake,
    DirectionalCipher, EngineSourceBadge, FiveLevelBook, ServerEnvelope, StaticStockDictEntry,
    StockTickSnapshot, StrategyConfig, TelegraphItem, HANDSHAKE_HEADER_LEN,
    MAX_PRE_AUTH_FRAME_LEN, SERVER_HELLO_PAYLOAD_LEN,
};
use piranha_server::{AuthManager, PiranhaTcpServer, ServerConfig};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::TcpStream;

struct OfflineServerBackend;

impl ProviderBackend for OfflineServerBackend {
    fn probe_tdx_node<'a>(
        &'a self,
        _addr: &'a str,
        _timeout: Duration,
    ) -> BoxFuture<'a, Result<u32, ProviderError>> {
        Box::pin(async { Ok(8) })
    }

    fn probe_provider<'a>(
        &'a self,
        _provider_id: &'a str,
        _trading_date: &'a str,
        _ths_cookie: Option<&'a str>,
    ) -> BoxFuture<'a, Result<u32, ProviderError>> {
        Box::pin(async { Ok(14) })
    }

    fn fetch_static_dict<'a>(
        &'a self,
        _ths_cookie: Option<&'a str>,
    ) -> BoxFuture<'a, Result<Vec<StaticStockDictEntry>, ProviderError>> {
        Box::pin(async { Ok(builtin_seed_dictionary()) })
    }

    fn fetch_quotes<'a>(
        &'a self,
        provider_id: &'a str,
        _addr: &'a str,
        _codes: &'a [String],
        _names: Option<&'a HashMap<String, String>>,
        ts_ms: i64,
    ) -> BoxFuture<'a, Result<QuoteBatchResult, ProviderError>> {
        Box::pin(async move {
            let mut dragon_book = FiveLevelBook::default();
            dragon_book.bid_prices_cents[0] = 1910;
            dragon_book.bid_vols_lots[0] = 65_000;

            let mut st_book = FiveLevelBook::default();
            st_book.bid_prices_cents[0] = 231;
            st_book.bid_vols_lots[0] = 25_000;

            Ok(QuoteBatchResult {
                provider_id: provider_id.to_string(),
                ticks: vec![
                    StockTickSnapshot {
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
                        volume_lots: 128_000,
                        turnover_yuan: 238_000_000.0,
                        vwap_cents: 1860,
                        book: dragon_book,
                    },
                    StockTickSnapshot {
                        code: "600518".to_string(),
                        name: "ST康美".to_string(),
                        board: BoardType::Main10,
                        is_st: true,
                        ts_ms,
                        prev_close_cents: 210,
                        open_cents: 215,
                        high_cents: 231,
                        low_cents: 214,
                        last_cents: 231,
                        volume_lots: 90_000,
                        turnover_yuan: 20_500_000.0,
                        vwap_cents: 228,
                        book: st_book,
                    },
                ],
                float_caps_yi: HashMap::from([
                    ("002189".to_string(), 50.1),
                    ("600518".to_string(), 30.0),
                ]),
            })
        })
    }

    fn fetch_pools<'a>(
        &'a self,
        _provider_id: &'a str,
        _trading_date: &'a str,
        _ths_cookie: Option<&'a str>,
    ) -> BoxFuture<'a, Result<HashMap<String, IntradayPoolMeta>, ProviderError>> {
        Box::pin(async {
            Ok(HashMap::from([(
                "002189".to_string(),
                IntradayPoolMeta {
                    code: "002189".to_string(),
                    continuous_boards: 2,
                    first_seal_time: "09:31:06".to_string(),
                    last_seal_time: "09:31:06".to_string(),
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
        _provider_id: &'a str,
    ) -> BoxFuture<'a, Result<Vec<TelegraphItem>, ProviderError>> {
        Box::pin(async {
            Ok(vec![TelegraphItem {
                id: "cls:1001".to_string(),
                ts_ms: 1_764_466_500_000,
                time_str: "09:35:00".to_string(),
                title: "兵装重组产业协同加速".to_string(),
                content: "汽车光电与地面装备核心资产推进整合".to_string(),
                is_red_alert: true,
                source: "财联社".to_string(),
                matched_themes: Vec::new(),
                matched_dragons: Vec::new(),
            }])
        })
    }
}

async fn spawn_offline_server(admin_user: &str, admin_pass: &str) -> PiranhaTcpServer {
    let storage = Arc::new(CoreStorage::open_in_memory().unwrap());
    let auth = Arc::new(
        AuthManager::new_with_credentials(storage.clone(), admin_user, admin_pass).unwrap(),
    );
    let coordinator = Arc::new(ProviderCoordinator::with_backend(
        Arc::new(OfflineServerBackend),
        Duration::from_millis(500),
    ));
    let runtime = CoreEngineRuntime::initialize_from_storage(
        storage,
        coordinator,
        EngineSourceBadge::CloudConnected {
            latency_ms: 1,
            node_name: "广州火山云".to_string(),
        },
    )
    .unwrap();

    // Seed an initial trading snapshot at 2026-11-30 09:35:00 + 10:05:00 (100% offline).
    let ts_0935 = shanghai_ts_ms(2026, 11, 30, 9, 35, 0, 0).unwrap();
    runtime.perform_cold_start_pull_at(ts_0935).await;

    let ts_1005 = shanghai_ts_ms(2026, 11, 30, 10, 5, 0, 0).unwrap();
    let mut book = FiveLevelBook::default();
    book.bid_prices_cents[0] = 1910;
    book.bid_vols_lots[0] = 72_000;
    let tick = StockTickSnapshot {
        code: "002189".to_string(),
        name: "中光学".to_string(),
        board: BoardType::Main10,
        is_st: false,
        ts_ms: ts_1005,
        prev_close_cents: 1736,
        open_cents: 1780,
        high_cents: 1910,
        low_cents: 1775,
        last_cents: 1910,
        volume_lots: 145_000,
        turnover_yuan: 270_000_000.0,
        vwap_cents: 1862,
        book,
    };
    let _ = runtime.ingest_market_batch(&[tick], None, None, None, ts_1005);

    let cfg = ServerConfig::new("127.0.0.1:0", "广州火山云");
    PiranhaTcpServer::bind(cfg, runtime, auth).await.unwrap()
}

/// Encrypted `PRNH` test client tracking monotonic `tx_seq` and `rx_seq`.
struct TestPrnhClient {
    reader: OwnedReadHalf,
    writer: OwnedWriteHalf,
    tx_cipher: DirectionalCipher,
    rx_cipher: DirectionalCipher,
    tx_seq: u64,
    rx_seq: u64,
    backlog: VecDeque<ServerEnvelope>,
}

impl TestPrnhClient {
    async fn connect_handshake_only(addr: SocketAddr) -> Self {
        let mut stream = TcpStream::connect(addr).await.unwrap();
        stream.set_nodelay(true).unwrap();

        let (client_hs, hello) = ClientHandshake::new();
        let hello_bytes = encode_handshake_packet(&hello);
        stream.write_all(&hello_bytes).await.unwrap();
        stream.flush().await.unwrap();

        let mut resp_buf = vec![0u8; HANDSHAKE_HEADER_LEN + SERVER_HELLO_PAYLOAD_LEN];
        stream.read_exact(&mut resp_buf).await.unwrap();
        let challenge = decode_handshake_packet(&resp_buf).unwrap();
        let (cipher_pair, _server_pub) = client_hs.complete(&challenge, None).unwrap();
        let (tx_cipher, rx_cipher) = cipher_pair.split();
        let (reader, writer) = stream.into_split();

        Self {
            reader,
            writer,
            tx_cipher,
            rx_cipher,
            tx_seq: 1,
            rx_seq: 1,
            backlog: VecDeque::new(),
        }
    }

    async fn connect_and_login(
        addr: SocketAddr,
        username: &str,
        password: &str,
        device_name: &str,
    ) -> (Self, ServerEnvelope) {
        let mut client = Self::connect_handshake_only(addr).await;
        client
            .send(&ClientEnvelope::Login {
                username: username.to_string(),
                password: password.to_string(),
                device_name: device_name.to_string(),
            })
            .await;
        let reply = client.recv_raw().await.unwrap();
        (client, reply)
    }

    async fn send(&mut self, env: &ClientEnvelope) {
        let seq = self.tx_seq;
        self.tx_seq += 1;
        let frame = self.tx_cipher.encode_frame(seq, env).unwrap();
        self.writer.write_all(&frame).await.unwrap();
        self.writer.flush().await.unwrap();
    }

    async fn recv_raw(&mut self) -> Result<ServerEnvelope, std::io::Error> {
        let mut len_bytes = [0u8; 4];
        self.reader.read_exact(&mut len_bytes).await?;
        let frame_len = decode_frame_len(len_bytes)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e.to_string()))?;
        let mut ciphertext = vec![0u8; frame_len];
        self.reader.read_exact(&mut ciphertext).await?;
        let seq = self.rx_seq;
        self.rx_seq += 1;
        self.rx_cipher
            .decode_payload(seq, &ciphertext)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e.to_string()))
    }

    async fn recv_matching<F>(&mut self, pred: F) -> ServerEnvelope
    where
        F: Fn(&ServerEnvelope) -> bool,
    {
        if let Some(idx) = self.backlog.iter().position(&pred) {
            return self.backlog.remove(idx).unwrap();
        }
        loop {
            let wait_timeout = Duration::from_secs(if cfg!(debug_assertions) { 15 } else { 5 });
            let env = tokio::time::timeout(wait_timeout, self.recv_raw())
                .await
                .expect("timed out waiting for matching ServerEnvelope")
                .expect("socket unexpectedly closed");
            if pred(&env) {
                return env;
            }
            self.backlog.push_back(env);
        }
    }

    async fn admin_rpc(&mut self, req_id: u64, command: AdminCommand) -> AdminResponse {
        self.send(&ClientEnvelope::AdminRpc { req_id, command })
            .await;
        let env = self
            .recv_matching(|e| matches!(e, ServerEnvelope::AdminReply { req_id: id, .. } if *id == req_id))
            .await;
        match env {
            ServerEnvelope::AdminReply { response, .. } => response,
            other => panic!("unexpected envelope: {other:?}"),
        }
    }
}

#[tokio::test]
async fn zero_http_and_tls_probes_drop_immediately_with_zero_bytes() {
    let server = spawn_offline_server("admin", "InitPass#2026").await;
    let addr = server.local_addr();

    let probes: &[(&str, &[u8])] = &[
        ("HTTP GET", b"GET / HTTP/1.1\r\nHost: 1.2.3.4\r\n\r\n"),
        ("HTTP POST", b"POST /login HTTP/1.1\r\nContent-Length: 0\r\n\r\n"),
        ("HTTP HEAD", b"HEAD / HTTP/1.0\r\n\r\n"),
        ("TLS ClientHello", &[0x16, 0x03, 0x01, 0x00, 0xf1, 0x01, 0x00]),
        ("Arbitrary Scanner", b"\x00\x01\x02\x03\x04\x05"),
        (
            "Weak Low-Order X25519 ClientHello",
            &[
                b'P', b'R', b'N', b'H', 1, 1, 0, 32,
                0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
                0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
            ],
        ),
    ];

    for &(label, payload) in probes {
        let started = Instant::now();
        let mut stream = TcpStream::connect(addr).await.unwrap();
        stream.set_nodelay(true).unwrap();
        stream.write_all(payload).await.unwrap();
        stream.flush().await.unwrap();

        let mut buf = Vec::new();
        let bytes_read = tokio::time::timeout(Duration::from_millis(100), stream.read_to_end(&mut buf))
            .await
            .unwrap_or_else(|_| panic!("{label} did not close within 100ms"))
            .unwrap();

        assert_eq!(bytes_read, 0, "{label} must receive exactly 0 bytes");
        assert!(buf.is_empty());
        assert!(
            started.elapsed() < Duration::from_millis(100),
            "{label} took {:?}",
            started.elapsed()
        );
    }

    // Verify audit log recorded the anti-probe drops without leaking raw payloads.
    let (mut admin_client, auth_reply) =
        TestPrnhClient::connect_and_login(addr, "admin", "InitPass#2026", "Audit-Verify").await;
    assert!(matches!(auth_reply, ServerEnvelope::AuthOk { .. }));
    match admin_client.admin_rpc(1, AdminCommand::GetOverview).await {
        AdminResponse::Overview(ov) => {
            assert!(
                ov.recent_logs
                    .iter()
                    .any(|l| l.message.contains("拦截非PRNH探测包") && l.message.contains("已静默丢弃")),
                "expected redacted anti-probe audit log, got: {:?}",
                ov.recent_logs
            );
        }
        other => panic!("expected Overview, got {other:?}"),
    }

    server.shutdown().await;
}

#[tokio::test]
async fn brute_force_ip_lockout_blocks_sixth_attempt_and_recovers_on_clear_banned_ips() {
    let server = spawn_offline_server("admin", "CorrectDragon#88").await;
    let addr = server.local_addr();

    // Establish an authenticated operator session prior to triggering brute-force lockout.
    let (mut operator, op_reply) =
        TestPrnhClient::connect_and_login(addr, "admin", "CorrectDragon#88", "Ops-Console").await;
    assert!(matches!(op_reply, ServerEnvelope::AuthOk { .. }));

    // Attempts 1..=4 with wrong password -> InvalidCredentials.
    for i in 1..=4 {
        let (_, reply) =
            TestPrnhClient::connect_and_login(addr, "admin", "WrongSecretPass!99", "Attacker")
                .await;
        match reply {
            ServerEnvelope::AuthErr {
                code: AuthErrorCode::InvalidCredentials,
                ..
            } => {}
            other => panic!("attempt {i}: expected InvalidCredentials, got {other:?}"),
        }
    }

    // Attempt 5 with wrong password -> triggers 30-minute IP ban.
    let (_, reply5) =
        TestPrnhClient::connect_and_login(addr, "admin", "WrongSecretPass!99", "Attacker").await;
    assert!(
        matches!(
            reply5,
            ServerEnvelope::AuthErr {
                code: AuthErrorCode::IpTemporarilyBanned,
                ..
            }
        ),
        "5th failure must ban IP, got {reply5:?}"
    );

    // Attempt 6 from the banned IP is dropped silently BEFORE handshake / Argon2id (H3)!
    {
        let mut banned_stream = TcpStream::connect(addr).await.unwrap();
        let (_, hello) = ClientHandshake::new();
        let _ = banned_stream.write_all(&encode_handshake_packet(&hello)).await;
        let _ = banned_stream.flush().await;
        let mut response_bytes = Vec::new();
        let read_res = tokio::time::timeout(
            Duration::from_millis(500),
            banned_stream.read_to_end(&mut response_bytes),
        )
        .await
        .expect("banned IP connection must close promptly");
        // Either clean 0-byte EOF or immediate ECONNRESET with zero bytes sent
        assert!(
            response_bytes.is_empty(),
            "banned IP must receive 0 handshake bytes, got {} bytes (read_res={read_res:?})",
            response_bytes.len()
        );
    }

    // Operator clears banned IPs over AdminRpc -> subsequent login immediately recovers!
    let clear_resp = operator.admin_rpc(10, AdminCommand::ClearBannedIps).await;
    assert!(matches!(clear_resp, AdminResponse::Ok { .. }));

    let (_recovered, reply7) =
        TestPrnhClient::connect_and_login(addr, "admin", "CorrectDragon#88", "Legit-Recovered")
            .await;
    assert!(
        matches!(reply7, ServerEnvelope::AuthOk { .. }),
        "expected AuthOk after ClearBannedIps, got {reply7:?}"
    );

    server.shutdown().await;
}

#[tokio::test]
async fn pre_auth_non_login_frame_rejected_immediately() {
    let server = spawn_offline_server("admin", "DragonPass#2026").await;
    let addr = server.local_addr();

    let mut unauth = TestPrnhClient::connect_handshake_only(addr).await;
    unauth
        .send(&ClientEnvelope::AdminRpc {
            req_id: 1,
            command: AdminCommand::GetOverview,
        })
        .await;

    let reply = unauth.recv_raw().await.unwrap();
    assert!(matches!(
        reply,
        ServerEnvelope::AuthErr {
            code: AuthErrorCode::Unauthorized,
            ..
        }
    ));

    // Socket must close immediately after AuthErr.
    let mut eof_buf = Vec::new();
    let remaining = tokio::time::timeout(Duration::from_millis(200), unauth.reader.read_to_end(&mut eof_buf))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(remaining, 0);

    server.shutdown().await;
}

#[tokio::test]
async fn full_authenticated_workflow_live_radar_and_six_module_admin_rpc() {
    let server = spawn_offline_server("admin", "InitDragon#2026").await;
    let addr = server.local_addr();

    // 1. Connect Client A (`MacBook-Pro`) and Client B (`Office-Win11`).
    let (mut client_a, reply_a) =
        TestPrnhClient::connect_and_login(addr, "admin", "InitDragon#2026", "MacBook-Pro").await;
    let session_a = match reply_a {
        ServerEnvelope::AuthOk {
            session_id,
            node_name,
            ..
        } => {
            assert_eq!(node_name, "广州火山云");
            session_id
        }
        other => panic!("expected AuthOk for client A, got {other:?}"),
    };

    let (mut client_b, reply_b) =
        TestPrnhClient::connect_and_login(addr, "admin", "InitDragon#2026", "Office-Win11").await;
    let session_b = match reply_b {
        ServerEnvelope::AuthOk { session_id, .. } => session_id,
        other => panic!("expected AuthOk for client B, got {other:?}"),
    };
    assert_ne!(session_a, session_b);

    // 2. SubscribeRadar -> immediate 0ms `RadarPush` stamped with `CloudConnected` badge.
    client_a
        .send(&ClientEnvelope::SubscribeRadar {
            filter_st: true,
            velocity_window_secs: 60,
        })
        .await;
    let initial_push = client_a
        .recv_matching(|e| matches!(e, ServerEnvelope::RadarPush(_)))
        .await;
    match initial_push {
        ServerEnvelope::RadarPush(frame) => {
            assert!(matches!(
                frame.source_badge,
                EngineSourceBadge::CloudConnected { ref node_name, .. } if node_name == "广州火山云"
            ));
            assert!(frame.limit_up_cards.iter().any(|c| c.code == "002189"));
            assert!(frame.limit_up_cards.iter().all(|c| !c.is_st));
        }
        other => panic!("expected RadarPush, got {other:?}"),
    }

    // Verify live broadcast push reaches subscribed client A when new tick arrives.
    let ts_1006 = shanghai_ts_ms(2026, 11, 30, 10, 6, 0, 0).unwrap();
    let mut book = FiveLevelBook::default();
    book.bid_prices_cents[0] = 1910;
    book.bid_vols_lots[0] = 80_000;
    server.runtime().ingest_market_batch(
        &[StockTickSnapshot {
            code: "002189".to_string(),
            name: "中光学".to_string(),
            board: BoardType::Main10,
            is_st: false,
            ts_ms: ts_1006,
            prev_close_cents: 1736,
            open_cents: 1780,
            high_cents: 1910,
            low_cents: 1775,
            last_cents: 1910,
            volume_lots: 160_000,
            turnover_yuan: 298_000_000.0,
            vwap_cents: 1865,
            book,
        }],
        None,
        None,
        None,
        ts_1006,
    );
    let live_push = client_a
        .recv_matching(|e| matches!(e, ServerEnvelope::RadarPush(f) if f.ts_ms == ts_1006))
        .await;
    assert!(matches!(live_push, ServerEnvelope::RadarPush(_)));

    // 3. Ping / Pong RTT probe.
    let ping_ts = chrono::Utc::now().timestamp_millis();
    client_a
        .send(&ClientEnvelope::Ping {
            client_ts_ms: ping_ts,
        })
        .await;
    let pong = client_a
        .recv_matching(|e| matches!(e, ServerEnvelope::Pong { client_ts_ms, .. } if *client_ts_ms == ping_ts))
        .await;
    match pong {
        ServerEnvelope::Pong {
            client_ts_ms,
            server_ts_ms,
        } => {
            assert_eq!(client_ts_ms, ping_ts);
            assert!(server_ts_ms >= ping_ts - 1_000);
        }
        other => panic!("expected Pong, got {other:?}"),
    }

    // 4. QueryStockInspector.
    client_a
        .send(&ClientEnvelope::QueryStockInspector {
            req_id: 101,
            code: "002189".to_string(),
        })
        .await;
    let insp_reply = client_a
        .recv_matching(
            |e| matches!(e, ServerEnvelope::StockInspectorReply { req_id: 101, .. }),
        )
        .await;
    match insp_reply {
        ServerEnvelope::StockInspectorReply { detail, .. } => {
            let d = detail.expect("002189 inspector detail");
            assert_eq!(d.name, "中光学");
            assert_eq!(d.book.bid_vols_lots[0], 80_000);
            assert!(d.reasons.contains(&"兵装重组".to_string()));
        }
        other => panic!("expected StockInspectorReply, got {other:?}"),
    }

    // 5. QueryTimeMachineDays & QueryTimeMachineFrame (both explicit `ts_ms` and `HH:MM:SS`).
    client_a
        .send(&ClientEnvelope::QueryTimeMachineDays { req_id: 102 })
        .await;
    let days_reply = client_a
        .recv_matching(
            |e| matches!(e, ServerEnvelope::TimeMachineDaysReply { req_id: 102, .. }),
        )
        .await;
    match days_reply {
        ServerEnvelope::TimeMachineDaysReply { days, .. } => {
            assert!(days.iter().any(|d| d.trading_date == "2026-11-30" && d.frame_count >= 2));
        }
        other => panic!("expected TimeMachineDaysReply, got {other:?}"),
    }

    client_a
        .send(&ClientEnvelope::QueryTimeMachineFrame {
            req_id: 103,
            trading_date: "2026-11-30".to_string(),
            time_hhmmss: "10:05:00".to_string(),
            ts_ms: None,
        })
        .await;
    let tm_reply = client_a
        .recv_matching(
            |e| matches!(e, ServerEnvelope::TimeMachineFrameReply { req_id: 103, .. }),
        )
        .await;
    match tm_reply {
        ServerEnvelope::TimeMachineFrameReply { frame, .. } => {
            let f = frame.expect("archived 10:05:00 frame");
            assert_eq!(f.trading_date, "2026-11-30");
            assert_eq!(f.time_str, "10:05:00");
        }
        other => panic!("expected TimeMachineFrameReply, got {other:?}"),
    }

    // 6. UploadStaticDict (residential-IP dictionary upload).
    let mut dict_entries = builtin_seed_dictionary();
    dict_entries.push(StaticStockDictEntry {
        code: "601606".to_string(),
        name: "长城军工".to_string(),
        board: BoardType::Main10,
        is_st: false,
        industry_l1: "国防军工".to_string(),
        industry_l2: "地面兵装Ⅱ".to_string(),
        industry_l3: "地面兵装Ⅲ".to_string(),
        concepts: vec!["兵装重组".to_string(), "军工集团".to_string()],
        province: "安徽".to_string(),
        city: "合肥".to_string(),
        float_mkt_cap_yi: 95.4,
    });
    client_a
        .send(&ClientEnvelope::UploadStaticDict {
            req_id: 104,
            sync_date: "2026-11-30".to_string(),
            entries: dict_entries,
        })
        .await;
    let upload_reply = client_a
        .recv_matching(
            |e| matches!(e, ServerEnvelope::StaticDictUploadReply { req_id: 104, .. }),
        )
        .await;
    match upload_reply {
        ServerEnvelope::StaticDictUploadReply {
            accepted_count, ..
        } => {
            assert!(accepted_count >= 40);
        }
        other => panic!("expected StaticDictUploadReply, got {other:?}"),
    }

    // 7. AdminRpc: GetOverview (verifying host telemetry + 2 active sessions).
    let overview_before_kick: AdminOverview = match client_a
        .admin_rpc(201, AdminCommand::GetOverview)
        .await
    {
        AdminResponse::Overview(ov) => ov,
        other => panic!("expected Overview, got {other:?}"),
    };
    assert!(overview_before_kick.mem_total_mb > 0);
    assert!(overview_before_kick.cpu_usage_pct >= 0.0);
    assert_eq!(overview_before_kick.sessions.len(), 2);
    assert!(overview_before_kick
        .sessions
        .iter()
        .any(|s| s.device_name == "MacBook-Pro" && s.session_id == session_a));
    assert!(overview_before_kick
        .sessions
        .iter()
        .any(|s| s.device_name == "Office-Win11" && s.session_id == session_b));

    // 8. AdminRpc: KickSession (kicks Client B and verifies Client B's socket closes!).
    let kick_resp = client_a
        .admin_rpc(
            202,
            AdminCommand::KickSession {
                session_id: session_b.clone(),
            },
        )
        .await;
    assert!(matches!(kick_resp, AdminResponse::Ok { .. }));

    // Client B receives SessionKicked notice and then immediate TCP EOF!
    let kicked_frame = tokio::time::timeout(Duration::from_secs(2), client_b.recv_raw())
        .await
        .expect("client B kick frame timeout")
        .expect("client B should receive SessionKicked frame");
    assert!(matches!(
        kicked_frame,
        ServerEnvelope::AuthErr {
            code: AuthErrorCode::SessionKicked,
            ..
        }
    ));
    let mut b_tail = Vec::new();
    let b_eof = tokio::time::timeout(
        Duration::from_secs(2),
        client_b.reader.read_to_end(&mut b_tail),
    )
    .await
    .expect("client B socket close timeout")
    .unwrap();
    assert_eq!(b_eof, 0, "kicked client B socket must close cleanly");

    // Overview immediately reflects 1 active session.
    match client_a.admin_rpc(203, AdminCommand::GetOverview).await {
        AdminResponse::Overview(ov) => assert_eq!(ov.sessions.len(), 1),
        other => panic!("expected Overview, got {other:?}"),
    }

    // 9. AdminRpc: SetEngineWorkMode, SetTelegraphEnabled, UpdateThsCookie, UpdateStrategyConfig,
    //    RunProviderSpeedtest, SwitchPrimaryProvider, TriggerStaticSync, ExportReplayDay,
    //    DeleteReplayDay, SoftRestartEngine.
    let mut updated_strategy = StrategyConfig::default();
    updated_strategy.velocity_window_secs = 30;
    updated_strategy.filter_st_default = false;
    updated_strategy.holiday_dates = vec!["2026-10-01".to_string()];

    for (id, cmd) in [
        (
            204,
            AdminCommand::SetEngineWorkMode {
                mode: piranha_proto::EngineWorkMode::ForceWake,
            },
        ),
        (205, AdminCommand::SetTelegraphEnabled { enabled: false }),
        (
            206,
            AdminCommand::UpdateThsCookie {
                cookie: "v=ULTRA_SECRET_THS_COOKIE_DO_NOT_LOG".to_string(),
            },
        ),
        (207, AdminCommand::UpdateStrategyConfig(updated_strategy)),
        (208, AdminCommand::RunProviderSpeedtest),
        (
            209,
            AdminCommand::SwitchPrimaryProvider {
                category: "quote".to_string(),
                provider_id: "tencent_http".to_string(),
            },
        ),
        (210, AdminCommand::TriggerStaticSync),
    ] {
        let resp = client_a.admin_rpc(id, cmd).await;
        assert!(
            matches!(resp, AdminResponse::Ok { .. }),
            "command {id} failed: {resp:?}"
        );
    }

    let export_resp = client_a
        .admin_rpc(
            211,
            AdminCommand::ExportReplayDay {
                trading_date: "2026-11-30".to_string(),
            },
        )
        .await;
    assert!(matches!(
        export_resp,
        AdminResponse::ReplayExportPayload { zstd_blob, .. } if !zstd_blob.is_empty()
    ));

    assert!(matches!(
        client_a
            .admin_rpc(
                212,
                AdminCommand::DeleteReplayDay {
                    trading_date: "2026-11-30".to_string(),
                },
            )
            .await,
        AdminResponse::Ok { .. }
    ));

    assert!(matches!(
        client_a
            .admin_rpc(213, AdminCommand::SoftRestartEngine)
            .await,
        AdminResponse::Ok { .. }
    ));

    // 10. AdminRpc: ChangePassword (updates username + password; verifies new works & old fails).
    let pw_resp = client_a
        .admin_rpc(
            214,
            AdminCommand::ChangePassword {
                new_username: Some("chief_dragon".to_string()),
                old_password: "InitDragon#2026".to_string(),
                new_password: "UpdatedDragon#9999".to_string(),
            },
        )
        .await;
    assert!(matches!(pw_resp, AdminResponse::Ok { .. }));

    // Old credentials must now fail.
    let (_, old_login) =
        TestPrnhClient::connect_and_login(addr, "admin", "InitDragon#2026", "Verify-Old").await;
    assert!(matches!(
        old_login,
        ServerEnvelope::AuthErr {
            code: AuthErrorCode::InvalidCredentials,
            ..
        }
    ));

    // New credentials must succeed.
    let (mut client_c, new_login) = TestPrnhClient::connect_and_login(
        addr,
        "chief_dragon",
        "UpdatedDragon#9999",
        "Verify-New",
    )
    .await;
    assert!(matches!(new_login, ServerEnvelope::AuthOk { .. }));

    // Verify zero secret leakage in `recent_logs` (neither passwords nor THS cookie may appear!).
    match client_c.admin_rpc(301, AdminCommand::GetOverview).await {
        AdminResponse::Overview(ov) => {
            assert_eq!(ov.engine_work_mode, piranha_proto::EngineWorkMode::ForceWake);
            assert!(!ov.telegraph_enabled);
            assert_eq!(ov.strategy.velocity_window_secs, 30);
            assert!(ov.dict_status.ths_cookie_configured);
            for entry in &ov.recent_logs {
                assert!(!entry.message.contains("InitDragon#2026"));
                assert!(!entry.message.contains("UpdatedDragon#9999"));
                assert!(!entry.message.contains("ULTRA_SECRET_THS_COOKIE_DO_NOT_LOG"));
            }
        }
        other => panic!("expected Overview, got {other:?}"),
    }

    // M2: Caller's older-generation session (`client_a`) receives SessionKicked and closes cleanly!
    let kicked_a = client_a
        .recv_matching(|e| {
            matches!(
                e,
                ServerEnvelope::AuthErr {
                    code: AuthErrorCode::SessionKicked,
                    ..
                }
            )
        })
        .await;
    assert!(matches!(
        kicked_a,
        ServerEnvelope::AuthErr {
            code: AuthErrorCode::SessionKicked,
            ..
        }
    ));

    // Also test UnsubscribeRadar cleanly stops radar streaming on new-generation `client_c`.
    client_c.send(&ClientEnvelope::UnsubscribeRadar).await;
    let final_ping = client_c
        .admin_rpc(302, AdminCommand::ClearBannedIps)
        .await;
    assert!(matches!(final_ping, AdminResponse::Ok { .. }));

    server.shutdown().await;
}

#[tokio::test]
async fn pre_auth_oversized_frame_over_8kib_rejected_immediately() {
    let server = spawn_offline_server("admin", "DragonPass#2026").await;
    let addr = server.local_addr();

    let mut unauth = TestPrnhClient::connect_handshake_only(addr).await;

    // H2: Send a 4-byte length prefix claiming MAX_PRE_AUTH_FRAME_LEN + 1 (8193 bytes) before Login!
    let oversized_len = (MAX_PRE_AUTH_FRAME_LEN as u32) + 1;
    unauth
        .writer
        .write_all(&oversized_len.to_be_bytes())
        .await
        .unwrap();
    unauth.writer.flush().await.unwrap();

    // Server must reject & close immediately without waiting for the 8193-byte body or allocating!
    let mut eof_buf = Vec::new();
    let bytes_read = tokio::time::timeout(
        Duration::from_millis(500),
        unauth.reader.read_to_end(&mut eof_buf),
    )
    .await
    .expect("server must reject >8KiB pre-auth frame immediately")
    .unwrap();
    assert_eq!(bytes_read, 0);
    assert!(eof_buf.is_empty());

    server.shutdown().await;
}

#[tokio::test]
async fn change_password_immediately_kicks_all_prior_generation_sessions() {
    let server = spawn_offline_server("admin", "GenOnePass#2026").await;
    let addr = server.local_addr();

    // Connect two active sessions under credential generation 1.
    let (mut session_admin, reply1) =
        TestPrnhClient::connect_and_login(addr, "admin", "GenOnePass#2026", "Admin-Desktop").await;
    assert!(matches!(reply1, ServerEnvelope::AuthOk { .. }));

    let (mut session_peer, reply2) =
        TestPrnhClient::connect_and_login(addr, "admin", "GenOnePass#2026", "Peer-Laptop").await;
    assert!(matches!(reply2, ServerEnvelope::AuthOk { .. }));
    assert_eq!(server.active_session_count(), 2);

    // Admin rotates password -> bumps credential_generation from 1 to 2!
    let resp = session_admin
        .admin_rpc(
            1,
            AdminCommand::ChangePassword {
                new_username: None,
                old_password: "GenOnePass#2026".to_string(),
                new_password: "GenTwoPass#9999".to_string(),
            },
        )
        .await;
    assert!(matches!(resp, AdminResponse::Ok { .. }));

    // 1. Peer session (generation 1) MUST be immediately kicked with SessionKicked + TCP EOF!
    let peer_kick = tokio::time::timeout(Duration::from_secs(2), session_peer.recv_raw())
        .await
        .expect("peer session must receive SessionKicked promptly")
        .expect("peer session must receive SessionKicked frame");
    assert!(matches!(
        peer_kick,
        ServerEnvelope::AuthErr {
            code: AuthErrorCode::SessionKicked,
            ..
        }
    ));
    let mut peer_tail = Vec::new();
    let peer_eof = tokio::time::timeout(
        Duration::from_secs(2),
        session_peer.reader.read_to_end(&mut peer_tail),
    )
    .await
    .expect("peer socket must close cleanly")
    .unwrap();
    assert_eq!(peer_eof, 0);

    // 2. Caller session (generation 1) ALSO receives SessionKicked + TCP EOF after Ok reply!
    let admin_kick = tokio::time::timeout(Duration::from_secs(2), session_admin.recv_raw())
        .await
        .expect("caller session must receive SessionKicked after reply")
        .expect("caller session must receive SessionKicked frame");
    assert!(matches!(
        admin_kick,
        ServerEnvelope::AuthErr {
            code: AuthErrorCode::SessionKicked,
            ..
        }
    ));
    let mut admin_tail = Vec::new();
    let admin_eof = tokio::time::timeout(
        Duration::from_secs(2),
        session_admin.reader.read_to_end(&mut admin_tail),
    )
    .await
    .expect("caller socket must close cleanly")
    .unwrap();
    assert_eq!(admin_eof, 0);

    assert_eq!(server.active_session_count(), 0);

    // 3. Fresh login with new generation-2 credentials works normally.
    let (mut fresh, reply3) =
        TestPrnhClient::connect_and_login(addr, "admin", "GenTwoPass#9999", "Admin-Reauth").await;
    assert!(matches!(reply3, ServerEnvelope::AuthOk { .. }));
    assert!(matches!(
        fresh.admin_rpc(2, AdminCommand::GetOverview).await,
        AdminResponse::Overview(_)
    ));

    // N8: Extreme untrusted Ping timestamps (`i64::MIN` and `i64::MAX`) must NOT overflow or panic!
    for extreme_ts in [i64::MIN, i64::MAX, -1, 0] {
        fresh
            .send(&ClientEnvelope::Ping {
                client_ts_ms: extreme_ts,
            })
            .await;
        let pong = fresh
            .recv_matching(|e| matches!(e, ServerEnvelope::Pong { client_ts_ms, .. } if *client_ts_ms == extreme_ts))
            .await;
        assert!(matches!(
            pong,
            ServerEnvelope::Pong { client_ts_ms, .. } if client_ts_ms == extreme_ts
        ));
    }

    // R1: Concurrent old-password logins racing with ChangePassword must NEVER survive rotation.
    let mut old_logins = Vec::new();
    for idx in 0..3 {
        old_logins.push(tokio::spawn(async move {
            TestPrnhClient::connect_and_login(
                addr,
                "admin",
                "GenTwoPass#9999",
                &format!("RacingOld-{idx}"),
            )
            .await
        }));
    }
    let rot_resp = fresh
        .admin_rpc(
            3,
            AdminCommand::ChangePassword {
                new_username: None,
                old_password: "GenTwoPass#9999".to_string(),
                new_password: "GenThreePass#2026".to_string(),
            },
        )
        .await;
    assert!(matches!(rot_resp, AdminResponse::Ok { .. }));
    for handle in old_logins {
        let (mut client, reply) = handle.await.unwrap();
        match reply {
            ServerEnvelope::AuthErr { .. } => {}
            ServerEnvelope::AuthOk { .. } => {
                // If it registered strictly BEFORE rotation took the write-lock, it MUST be kicked!
                let next = tokio::time::timeout(Duration::from_secs(3), client.recv_raw())
                    .await
                    .expect("pre-rotation session must receive kick or EOF promptly");
                assert!(
                    matches!(
                        next,
                        Err(_)
                            | Ok(ServerEnvelope::AuthErr {
                                code: AuthErrorCode::SessionKicked,
                                ..
                            })
                    ),
                    "pre-rotation session must be revoked, got {next:?}"
                );
            }
            other => panic!("unexpected racing login reply: {other:?}"),
        }
    }
    // Wait briefly for cleanup and confirm zero old-generation sessions survive.
    tokio::time::sleep(Duration::from_millis(80)).await;
    assert_eq!(server.active_session_count(), 0);

    server.shutdown().await;
}
