# Piranha Dual-Mode A-Share Short-Term Workstation Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Build Piranha, a cross-platform (macOS & Windows) sub-second A-share short-term trading workstation with a shared Rust quant engine (`piranha-core`), a zero-WebUI pure-binary encrypted TCP cloud server (`piranha-server`) for Guangzhou Volcengine 4C4G VPS, in-client username/password server administration, 3-second automatic local engine failover, and an Impeccable Operate-grade financial UI (`piranha-desktop`).

**Architecture:** A Rust Cargo Workspace (`crates/piranha-proto`, `crates/piranha-core`, `crates/piranha-server`, `apps/piranha-desktop/src-tauri`) shares 100% of the free multi-source ingestion (TDX TCP, Tencent/Sina snapshots, THS/Eastmoney limit-up pools, CLS telegraph), 500ms sliding-window ring buffers, 6-dimensional inverted-index clustering, seal-withdrawal FSM, and SQLite/Zstd Time-Machine recorder. `piranha-server` exposes ONLY a magic-header (`"PRNH"`) X25519 + ChaCha20-Poly1305 encrypted TCP socket with Argon2id login (silently dropping any HTTP/Web probe), while `piranha-desktop` (Tauri v2 + React 19 + TypeScript + TailwindCSS) connects to the cloud server with automatic 3-second failover to its embedded `piranha-core` instance.

**Tech Stack:** Rust 2021 (`tokio`, `serde`, `rmp-serde`, `zstd`, `rusqlite`, `x25519-dalek`, `chacha20poly1305`, `argon2`, `reqwest`), Tauri v2, React 19, TypeScript 5, Vite 6, TailwindCSS 4, Zustand 5, `lucide-react`, Vitest.

---

## Workspace File Map

```text
piranha/
├── Cargo.toml                                        # Workspace root manifest
├── crates/
│   ├── piranha-proto/
│   │   ├── Cargo.toml
│   │   └── src/
│   │       ├── lib.rs                                # Public exports
│   │       ├── market.rs                             # BoardType (Main10 incl. ST with is_st flag, ChiNext20, Star20, Bse30), MarketCyclePhase, SectorLifecycleState (Accumulation/Ignition/Dominance/Retreat), SealQualityGrade, StockGeneScore, StockQuote, RadarFrame, ClusterGroup, LimitUpCard, MiniHudSnapshot
│   │       ├── admin.rs                              # AdminOverview, ProviderHealth, ReplayDayInfo, StrategyConfig, AdminCommand, AdminResponse
│   │       └── wire.rs                               # PRNH magic bytes, X25519 handshake packets, ChaCha20-Poly1305 length-prefixed framing
│   ├── piranha-core/
│   │   ├── Cargo.toml
│   │   └── src/
│   │       ├── lib.rs                                # CoreEngine orchestrator & broadcast channels
│   │       ├── calendar.rs                           # A-share trading session state machine (PreMarket, CallAuction, Trading, Lunch, Closed)
│   │       ├── dictionary.rs                         # StockStaticProfile, u16 tag interner, 1/2-gram tokenizer + stopword filter
│   │       ├── ring_buffer.rs                        # 360-slot 500ms TickRingBuffer, velocity (10s/30s/60s/180s), 09:20 auction delta, 3s seal withdrawal FSM
│   │       ├── aggregator.rs                         # 6-dim clustering (leader = 日内龙头), SectorLifecycleState (抢筹/点火/强势/撤退), MarketCyclePhase (冰点/试错/发酵/高潮/退潮), 10cm->20cm/30cm弹性龙头 matcher, board ladder & S/A/B/C seal quality
│   │       ├── gene_memory.rs                        # 90-day self-calibrating StockGeneScore (担任日内龙头次数, 历史封板胜率/炸板惯犯排雷, 次日溢价率排雷, 严重异动偏离监控)
│   │       ├── storage.rs                            # SQLite WAL static dictionary + 90-day gene history + Zstd 1-sec Time-Machine frame archive
│   │       └── providers/
│   │           ├── mod.rs                            # QuoteProvider, PoolProvider, StaticSyncProvider, TelegraphProvider traits + failover manager
│   │           ├── tdx_quote.rs                      # Public TDX TCP (:7709) multi-broker connection pool + speedtest
│   │           ├── http_quote.rs                     # Tencent (qt.gtimg.cn) & Sina (hq.sinajs.cn) batch snapshot fallback
│   │           ├── limit_pools.rs                    # THS limit_up_pool/open_limit_pool (+ reason parser) & Eastmoney ZT/ZB/DT pool dual-active
│   │           ├── static_sync.rs                    # 08:50 Shenwan L1-L2-L3, THS concepts, province/city, float mkt cap sync
│   │           └── telegraph.rs                      # 7x24 CLS / Xuangubao breaking news stream + keyword-to-concept linker
│   └── piranha-server/
│       ├── Cargo.toml
│       └── src/
│           ├── main.rs                               # Headless daemon entrypoint for Guangzhou 4C4G Linux VPS
│           ├── auth.rs                               # Argon2id password store, IP brute-force rate limiter (5 fails -> 30m ban), audit log
│           └── tcp_server.rs                         # Zero-HTTP PRNH binary TCP listener, silent probe dropper, encrypted session & Admin RPC handler
├── apps/
│   └── piranha-desktop/
│       ├── package.json
│       ├── index.html                                # Main workstation entry
│       ├── mini-hud.html                             # Frameless Always-on-Top MiniHud entry
│       ├── vite.config.ts
│       ├── src/
│       │   ├── styles/tokens.css                     # Obsidian Graphite tokens, 1px hairline utilities, tabular-nums rules, custom scrollbars
│       │   ├── stores/useWorkstationStore.ts         # Zustand store: RadarFrame state, inline tag filter, selected stock, connection/failover state, Time-Machine
│       │   ├── components/
│       │   │   ├── TopCommandBar.tsx                 # F1-F4 segmented switch, global sentiment thermometer, cloud/local latency pill
│       │   │   ├── AlertFilterStrip.tsx              # Seal withdrawal banner, velocity window switch, noise-word toggle, MiniHud launcher
│       │   │   ├── ResonanceMatrix.tsx               # 3-column 6-dim clustering radar (Velocity, Seal Strength, Limit-Up & + Dark Themes)
│       │   │   ├── InspectorDock.tsx                 # Zero-modal intraday SVG chart, 5-level orderbook, external TDX/THS trigger, 7x24 telegraph
│       │   │   ├── AuctionLadderView.tsx             # 09:15-09:25 Call Auction monitor + N-board promotion ladder & full Limit-Up Gene cards
│       │   │   ├── ServerAdminConsole.tsx            # Username/password login bar + 6 server admin control panels
│       │   │   └── TimeMachineBar.tsx                # Bottom 09:15-15:00 replay scrubber & playback speed control
│       │   ├── windows/
│       │   │   ├── MainWorkstation.tsx
│       │   │   └── MiniHudWindow.tsx                 # 3-column compact Always-on-Top pool (Sealed / Broken / Retreat)
│       │   └── main.tsx
│       └── src-tauri/
│           ├── Cargo.toml
│           ├── tauri.conf.json
│           └── src/
│               ├── main.rs
│               ├── router.rs                         # EngineSourceRouter (CloudPreferred with 3s auto-failover to embedded Local piranha-core)
│               ├── cloud_client.rs                   # PRNH binary encrypted TCP client, 1s heartbeat, Admin RPC caller, residential-IP dict uploader
│               └── os_bridge.rs                      # Windows TDX PostMessage / THS clipboard sync, macOS clipboard/scheme sync, native audio alert
└── deploy/
    └── volcengine-gz/
        ├── install-gz-vps.sh                         # Systemd daemon installer + ipset China-only UFW firewall rule setup
        └── piranha-server.service
```

---

### Task 1: Initialize Cargo Workspace & `piranha-proto` Binary Wire Protocol

**Files:**
- Create: `Cargo.toml`
- Create: `crates/piranha-proto/Cargo.toml`
- Create: `crates/piranha-proto/src/lib.rs`
- Create: `crates/piranha-proto/src/market.rs`
- Create: `crates/piranha-proto/src/admin.rs`
- Create: `crates/piranha-proto/src/wire.rs`

- [ ] **Step 1: Create workspace manifest and `piranha-proto` crate with failing wire/codec tests**

Create `Cargo.toml`:
```toml
[workspace]
resolver = "2"
members = [
    "crates/piranha-proto",
    "crates/piranha-core",
    "crates/piranha-server",
]

[workspace.package]
version = "0.1.0"
edition = "2021"
license = "MIT"
```

Create `crates/piranha-proto/Cargo.toml`:
```toml
[package]
name = "piranha-proto"
version.workspace = true
edition.workspace = true

[dependencies]
serde = { version = "1.0", features = ["derive"] }
rmp-serde = "1.3"
zstd = "0.13"
chacha20poly1305 = "0.10"
x25519-dalek = { version = "2.0", features = ["static_secrets"] }
sha2 = "0.10"
rand_core = { version = "0.6", features = ["getrandom"] }
thiserror = "2.0"
```

Write `crates/piranha-proto/src/wire.rs` unit tests asserting:
1. Magic header check rejects `"GET "` (`HTTP` probe) immediately with `WireError::InvalidMagic` before allocating buffers.
2. X25519 ephemeral key exchange + `ChaCha20Poly1305` + `Zstd` round-trips `ServerEnvelope` and `ClientEnvelope` losslessly.

```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_http_get_probe_immediately() {
        let http_probe = b"GET / HTTP/1.1\r\n";
        let err = verify_magic_prefix(&http_probe[..4]).unwrap_err();
        assert!(matches!(err, WireError::InvalidMagic));
    }

    #[test]
    fn encrypted_compressed_frame_roundtrip() {
        let (client_cipher, server_cipher) = establish_test_cipher_pair();
        let msg = ClientEnvelope::Login {
            username: "admin".into(),
            password: "strong-password".into(),
            device_name: "MacBook-Pro".into(),
        };
        let encoded = encode_encrypted_frame(&client_cipher, 1, &msg).unwrap();
        let decoded: ClientEnvelope = decode_encrypted_frame(&server_cipher, 1, &encoded).unwrap();
        assert_eq!(msg, decoded);
    }
}
```

- [ ] **Step 2: Run `cargo test -p piranha-proto` to confirm compilation/test cycle**
Run: `cargo test -p piranha-proto`
Expected: PASS on both protocol security and serialization tests.

- [ ] **Step 3: Commit Task 1**
```bash
git add Cargo.toml crates/piranha-proto
git commit -m "feat(proto): add PRNH zero-HTTP encrypted binary wire protocol and domain models"
```

---

### Task 2: A-Share Limit Price Rules, Static Gene Dictionary & Stopword N-Gram Tokenizer (`piranha-core`)

**Files:**
- Create: `crates/piranha-core/Cargo.toml`
- Create: `crates/piranha-core/src/lib.rs`
- Create: `crates/piranha-core/src/calendar.rs`
- Create: `crates/piranha-core/src/dictionary.rs`

- [ ] **Step 1: Write unit tests for A-share limit-up rounding, board classification, and Chinese 1/2-gram stopword filtering**

Test cases in `crates/piranha-core/src/dictionary.rs`:
- `002189` (`中光学`) -> `BoardType::Main10`, 10% limit calculation to exact `0.01` RMB half-up rounding; 2-grams `["中光", "光学"]` (`is_noise = false`).
- `688237` (`超卓航科`) -> `BoardType::Star20`, 20% limit calculation.
- `301583` (`托伦斯`) -> `BoardType::ChiNext20`, 20% limit calculation.
- `831152` / `920001` -> `BoardType::Bse30`, 30% limit calculation.
- `002156` (`瑞星股份`) -> `"股份"` marked `is_noise = true`, `"瑞星"` marked `is_noise = false`; single chars `'股'`, `'份'` marked `is_noise = true`.

- [ ] **Step 2: Run test to verify failure, then implement `dictionary.rs` & `calendar.rs`**
Run: `cargo test -p piranha-core dictionary`
Expected: PASS all board rules, half-up cent rounding (`(prev_close_cents * ratio + 50) / 100`), and `u16` tag interning.

- [ ] **Step 3: Commit Task 2**
```bash
git add crates/piranha-core
git commit -m "feat(core): implement A-share board limit rules, tag interner, and stopword n-gram tokenizer"
```

---

### Task 3: `TickRingBuffer` Velocity Engine, Call Auction Monitor & Seal-Withdrawal Alert FSM

**Files:**
- Create: `crates/piranha-core/src/ring_buffer.rs`
- Modify: `crates/piranha-core/src/lib.rs`

- [ ] **Step 1: Write deterministic unit tests for sliding velocities, lunch-break continuity, 09:20 auction delta, and 3s seal withdrawal**

Test cases in `crates/piranha-core/src/ring_buffer.rs`:
1. `test_1min_velocity_across_lunch_break`: Tick at `11:29:30` (`10.00`) and tick at `13:00:30` (`10.55`) computes 60-trading-second velocity `+5.50%` seamlessly without counting the 90-minute lunch break as elapsed trading time.
2. `test_seal_withdrawal_alert_with_debounce`: Stock sealed at `19.10` with `142_000_000` RMB bid1 seal at `t=0`, drops to `48_000_000` RMB at `t=2500ms` (`-66.2%` <= `-40%` threshold) -> emits `Some(SealWithdrawAlert)`; subsequent drop at `t=3000ms` within 60s cooldown -> emits `None` (debounced); re-seal and new drop after cooldown -> emits alert again.
3. `test_call_auction_0920_retention`: Captures `09:19:55` vs `09:20:05` unmatched bid value and flags fake-order cancellation vs genuine post-09:20 aggressive bidding (`抢筹`).

- [ ] **Step 2: Implement `TickRingBuffer` (360 fixed slots per stock) and verify all tests pass**
Run: `cargo test -p piranha-core ring_buffer`
Expected: PASS with zero heap allocations during `push_tick`.

- [ ] **Step 3: Commit Task 3**
```bash
git add crates/piranha-core/src/ring_buffer.rs crates/piranha-core/src/lib.rs
git commit -m "feat(core): add 360-slot TickRingBuffer velocity, call auction, and seal withdrawal FSM"
```

---

### Task 4: 6-Dimensional Real-Time Aggregator, 10cm→20cm Arbitrage Matcher & Sentiment Ladder

**Files:**
- Create: `crates/piranha-core/src/aggregator.rs`
- Create: `crates/piranha-core/src/storage.rs`

- [ ] **Step 1: Write unit tests reproducing Reference Images #1, #2, #3 + Noise Filter + 10/20cm Matching + Zstd Time-Machine**

Test cases:
1. Feed synthetic snapshot containing `长城军工` (10cm sealed, reason `兵装重组+弹药装备+央企`), `建设工业` (10cm sealed, reason `军工装备+兵装重组+机器人概念`), `中光学` (10cm sealed, reason `兵装重组+汽车光电`), and `中光防雷` (20cm surging `+14.2%`, unsealed).
2. Assert `+`-split dark theme cluster outputs `兵装重组: count=3, leader=长城军工`.
3. Assert 2-gram cluster with `filter_noise=true` outputs `中光: count=2, leader=中光学` and omits `股份`.
4. Assert 10cm->20cm matcher recommends `300414 中光防雷 (20cm)` under the `军工 / 中光` resonance cluster.
5. Assert `TimeMachineStorage` writes 10 compressed `RadarFrame` records into SQLite and queries arbitrary `hh:mm:ss` timestamp via `<= ts` index in `< 2ms`.

- [ ] **Step 2: Implement `aggregator.rs` and `storage.rs` and run tests**
Run: `cargo test -p piranha-core`
Expected: PASS all clustering, arbitrage, ladder, sentiment, and SQLite Zstd Time-Machine tests.

- [ ] **Step 3: Commit Task 4**
```bash
git add crates/piranha-core/src/aggregator.rs crates/piranha-core/src/storage.rs
git commit -m "feat(core): implement 6-dim clustering, 10/20cm arbitrage matcher, and SQLite Zstd Time-Machine"
```

---

### Task 5: Multi-Source Free Data Providers with Failover (`TDX TCP`, `Tencent/Sina`, `THS/Eastmoney Pools`, `CLS Telegraph`)

**Files:**
- Create: `crates/piranha-core/src/providers/mod.rs`
- Create: `crates/piranha-core/src/providers/tdx_quote.rs`
- Create: `crates/piranha-core/src/providers/http_quote.rs`
- Create: `crates/piranha-core/src/providers/limit_pools.rs`
- Create: `crates/piranha-core/src/providers/static_sync.rs`
- Create: `crates/piranha-core/src/providers/telegraph.rs`

- [ ] **Step 1: Write parser & failover unit tests with captured real payload fixtures**
- Test TDX binary Level-1 5-level quote packet decoding (`0x053E` batch stock quote response).
- Test Tencent `v_sz002189="51~中光学~002189~19.10~17.36~..."` parser.
- Test THS `limit_up_pool` JSON (`reason_type: "兵装重组+汽车光电+智能眼镜+央企"`) & Eastmoney `getTopicZTPool` fallback merger.
- Test `ProviderCoordinator` automatic switch from primary to fallback when primary returns timeout/error.

- [ ] **Step 2: Implement providers and verify tests**
Run: `cargo test -p piranha-core providers`
Expected: PASS all binary/JSON/text parsers and provider failover tests.

- [ ] **Step 3: Commit Task 5**
```bash
git add crates/piranha-core/src/providers
git commit -m "feat(core): implement free multi-source providers (TDX, Tencent/Sina, THS/EM pools, CLS) with auto-failover"
```

---

### Task 6: Zero-WebUI `piranha-server` Daemon (Encrypted Binary TCP, Argon2id Auth & 6-Module Admin RPC)

**Files:**
- Create: `crates/piranha-server/Cargo.toml`
- Create: `crates/piranha-server/src/auth.rs`
- Create: `crates/piranha-server/src/tcp_server.rs`
- Create: `crates/piranha-server/src/main.rs`
- Create: `deploy/volcengine-gz/install-gz-vps.sh`
- Create: `deploy/volcengine-gz/piranha-server.service`

- [ ] **Step 1: Write integration tests for `piranha-server` TCP security, brute-force lockout, and Admin RPC**
1. Connect raw TCP socket and send `"GET / HTTP/1.1\r\nHost: example.com\r\n\r\n"` -> assert server returns **0 bytes** (`EOF`) within `50ms` (strict zero-HTTP compliance).
2. Perform valid `"PRNH"` + X25519 handshake -> send 5 wrong passwords -> assert 6th attempt with right password returns `AuthError::IpTemporarilyBanned`.
3. Authenticate with valid Argon2id credentials -> execute Admin RPCs (`GetOverview`, `RunProviderSpeedtest`, `UpdateStrategyConfig`, `ListReplayDays`, `ChangePassword`, `SoftRestartEngine`) -> assert state updates persist and broadcast to subscribed clients.

- [ ] **Step 2: Implement `auth.rs`, `tcp_server.rs`, `main.rs`, and Guangzhou deployment scripts**
Run: `cargo test -p piranha-server`
Expected: PASS all security, anti-probe, lockout, streaming, and Admin RPC integration tests.

- [ ] **Step 3: Commit Task 6**
```bash
git add crates/piranha-server deploy/volcengine-gz
git commit -m "feat(server): build zero-WebUI PRNH encrypted TCP daemon, Argon2id auth, and Admin RPCs"
```

---

### Task 7: Tauri v2 Desktop Host, 3s Dual-Mode Failover Router & Local OS Stock-Linkage Bridge

**Files:**
- Create: `apps/piranha-desktop/src-tauri/Cargo.toml`
- Create: `apps/piranha-desktop/src-tauri/tauri.conf.json`
- Create: `apps/piranha-desktop/src-tauri/build.rs`
- Create: `apps/piranha-desktop/src-tauri/src/cloud_client.rs`
- Create: `apps/piranha-desktop/src-tauri/src/router.rs`
- Create: `apps/piranha-desktop/src-tauri/src/os_bridge.rs`
- Create: `apps/piranha-desktop/src-tauri/src/main.rs`

- [ ] **Step 1: Write failover integration test for `EngineSourceRouter`**
- Start local mock `piranha-server` on ephemeral port; configure `EngineSourceRouter` in `RunMode::CloudPreferred`.
- Verify client receives frames with `source = CloudGuangzhou`.
- Shut down mock server; verify within `3.2s` router transitions automatically to `source = LocalFailoverActive` and emits frames directly from embedded `piranha-core` without dropping the subscription channel.

- [ ] **Step 2: Implement `cloud_client.rs`, `router.rs`, `os_bridge.rs` (Windows TDX `RegisterWindowMessage("Stock")` + THS/EM safe clipboard restore; macOS clipboard/URL trigger), and Tauri commands**
Run: `cargo test --manifest-path apps/piranha-desktop/src-tauri/Cargo.toml`
Expected: PASS dual-mode failover and OS bridge command unit tests.

- [ ] **Step 3: Commit Task 7**
```bash
git add Cargo.toml apps/piranha-desktop/src-tauri
git commit -m "feat(desktop-rust): add Tauri v2 host, 3s cloud-to-local failover router, and TDX/THS OS bridge"
```

---

### Task 8: Impeccable + Taste-Skill Design System & Main Workstation React UI (`F1` Radar, `F2` Auction/Ladder, Right Dock, Time-Machine)

**Files:**
- Create: `apps/piranha-desktop/package.json`
- Create: `apps/piranha-desktop/vite.config.ts`
- Create: `apps/piranha-desktop/index.html`
- Create: `apps/piranha-desktop/src/styles/tokens.css`
- Create: `apps/piranha-desktop/src/stores/useWorkstationStore.ts`
- Create: `apps/piranha-desktop/src/components/TopCommandBar.tsx`
- Create: `apps/piranha-desktop/src/components/AlertFilterStrip.tsx`
- Create: `apps/piranha-desktop/src/components/ResonanceMatrix.tsx`
- Create: `apps/piranha-desktop/src/components/InspectorDock.tsx`
- Create: `apps/piranha-desktop/src/components/AuctionLadderView.tsx`
- Create: `apps/piranha-desktop/src/components/TimeMachineBar.tsx`
- Create: `apps/piranha-desktop/src/windows/MainWorkstation.tsx`
- Create: `apps/piranha-desktop/src/main.tsx`

- [ ] **Step 1: Enforce Impeccable Operate & Taste-Skill Craft Floor in tokens & component tests**
- `tokens.css`: Obsidian Graphite surfaces (`#0B0D10`, `#101318`, `#151920`), `1px` `#212731` structural hairlines, `4px` sharp control radius, strict A-share semantic tokens (`--up: #EE3F4D`, `--down: #18A058`, `--warn: #F59E0B`, `--focus: #38BDF8`), `tabular-nums` utility, themed scrollbars & focus-visible rings, zero emojis, zero violet/gradient slop.
- Write Vitest component tests verifying: keyboard shortcuts (`F1`–`F4`, `Esc` clears active tag filter), inline cross-column tag highlight, noise-word toggle filtering, zero-modal stock click updating `InspectorDock` + invoking OS bridge.

- [ ] **Step 2: Build UI components and verify Vitest + production bundle build**
Run: `cd apps/piranha-desktop && npm test -- --run && npm run build`
Expected: PASS all UI interaction tests and clean TypeScript/Vite build with zero warnings.

- [ ] **Step 3: Commit Task 8**
```bash
git add apps/piranha-desktop
git commit -m "feat(ui): build Impeccable Operate-grade 3-column radar, auction ladder, inspector dock, and Time-Machine"
```

---

### Task 9: In-Client Server Admin Console (`F4`) & Frameless Always-on-Top `MiniHud` Window

**Files:**
- Create: `apps/piranha-desktop/mini-hud.html`
- Create: `apps/piranha-desktop/src/components/ServerAdminConsole.tsx`
- Create: `apps/piranha-desktop/src/windows/MiniHudWindow.tsx`
- Modify: `apps/piranha-desktop/src/windows/MainWorkstation.tsx`

- [ ] **Step 1: Write Vitest tests for `ServerAdminConsole` & `MiniHudWindow`**
- Test `ServerAdminConsole`: renders inline connection & Argon2id login bar (`IP:Port`, `Username`, `Password`, `RunMode` selector) and all 6 management cards (Telemetry & Kick Session, Upstream TDX Speedtest & Source Switch, Static Dict + Residential-IP Upload, Time-Machine Retention & Export, Stopwords & Seal Alert Thresholds, Security Audit Logs + Change Password + Soft Restart).
- Test `MiniHudWindow`: renders compact 3-column (`实时封板池` / `今日炸板池` / `断板退潮池`), Always-on-Top pin toggle, opacity slider, and single-click stock linkage.

- [ ] **Step 2: Implement `ServerAdminConsole.tsx` and `MiniHudWindow.tsx` and run test + build**
Run: `cd apps/piranha-desktop && npm test -- --run && npm run build`
Expected: PASS all tests and multi-entry Vite build (`index.html` + `mini-hud.html`).

- [ ] **Step 3: Commit Task 9**
```bash
git add apps/piranha-desktop
git commit -m "feat(ui): add in-client zero-WebUI Server Admin Console and frameless Always-on-Top MiniHud"
```

---

### Task 10: End-to-End Verification, Visual Craft Audit & Cross-Platform Build Pipeline

**Files:**
- Create: `.github/workflows/release-cross-platform.yml`
- Create: `README.md`

- [ ] **Step 1: Run full Rust workspace test suite + Tauri build check + headless visual audit**
Run:
```bash
cargo test --workspace
cargo check --manifest-path apps/piranha-desktop/src-tauri/Cargo.toml
cd apps/piranha-desktop && npm run build
```
Expected: 100% tests passing across `piranha-proto`, `piranha-core`, `piranha-server`, and `piranha-desktop`.

- [ ] **Step 2: Capture rendered desktop viewports (`1440x900`, `1280x800`, and `MiniHud` `420x680`) and verify against Impeccable Craft Floor**
- Verify contrast ratios >= 4.5:1, zero horizontal overflow, `tabular-nums` alignment on all numeric columns, zero emojis, zero modals blocking radar workflow, and working F1–F4 views.

- [ ] **Step 3: Commit CI/CD workflow (macOS Universal `.dmg` + Windows x64 `.msi`/`.exe` + Linux x86_64 `piranha-server`) and operator guide**
```bash
git add .github/workflows/release-cross-platform.yml README.md
git commit -m "chore(release): add macOS/Windows/Linux CI build pipeline and Guangzhou VPS deployment guide"
```
