# Bugfix brief — persist cloud login config; blank MiniHUD on Windows

Branch: `fix/cloud-config-minihud` (off `main`). Implement exactly this. Commit on the branch; do not push or merge.
Repo root: `/Users/louisleung/orca/projects/A股盯盘软件开发for MAC and WIN`

Checks that must pass before you finish:
- `cargo test --locked --workspace` and `RUSTFLAGS="-D warnings" cargo build --locked --workspace`
- `cargo test --locked --manifest-path apps/piranha-desktop/src-tauri/Cargo.toml` and `RUSTFLAGS="-D warnings" cargo build --locked --manifest-path apps/piranha-desktop/src-tauri/Cargo.toml`
- `cd apps/piranha-desktop && npm ci && npm test -- --run && npm run build`
- If you add a crate, `Cargo.lock` changes are expected; use `cargo update -p <crate>` scope only, never a blanket `cargo update`.

Do not weaken any existing security behavior (TOFU fingerprint pinning, `require_main_window`, IPC length limits, private 0700 data dir, redacted password `Debug`).

---

## Bug 1 — Cloud server config is not remembered

**Symptom:** In 云端控台 (F4), after entering server address, username and password and connecting successfully, the next app launch shows empty fields and does not reconnect.

**Root cause (verified):** `apps/piranha-desktop/src-tauri/src/router.rs` keeps the config only in memory: `saved_cloud_config: RwLock<Option<CloudConnectionConfig>>` (set around the `SupervisorAction::InstallCloud` handler, ~line 804; cleared on disconnect ~line 812). Nothing is written to disk and nothing is loaded at startup.

**Required behavior:**
1. On every **successful** cloud connect (the place that currently sets `saved_cloud_config = Some(config)`), persist:
   - Non-secret fields — `addr`, `username`, `device_name`, `expected_server_fingerprint` (already the verified pin) — in the local SQLite KV that the router already uses (`self.inner.local_runtime.storage().set_kv/get_kv`), under one key `cloud_saved_config` as JSON, plus `cloud_auto_connect = "1"`.
   - The **password in the OS credential store**, never in SQLite, never in a file, never in logs: use the `keyring` crate (v3, features `apple-native`, `windows-native`, `linux-native`) with service `com.piranha.workstation` and account `cloud:{canonical_addr}:{username}`. Put it behind a small module `src-tauri/src/credential_store.rs` with a trait (`get/set/delete`) so tests can use an in-memory fake; production uses keyring.
   - If the keychain write fails, keep the connection working, persist the non-secret fields anyway, and surface a non-fatal warning (`statusBanner`): `密码未能保存到系统钥匙串，下次需重新输入`.
2. On app startup (router construction / `lib.rs` setup, after the local engine starts): if `cloud_saved_config` exists, `cloud_auto_connect == "1"`, the run mode is not `LocalOnly`, and the keychain returns a password → spawn a background `connect_cloud` with that config (fingerprint pin enforced exactly as today). Failure must just fall back to the local engine as today (existing failover), with no modal.
3. New Tauri command `get_saved_cloud_config` (main window only, `require_main_window`) returning `{ addr, username, device_name, has_saved_password: bool, auto_connect: bool }` — **never the password**. Register it in `lib.rs`; add it to `src/api/tauriBridge.ts` (mock fallback returns `null`).
4. Frontend `ServerAdminConsole.tsx` connection form: on mount, call `get_saved_cloud_config` and prefill address/username/device. When `has_saved_password` is true, show the password input empty with placeholder `已保存（留空则使用已保存密码）`. Submitting with an empty password must use the saved one: implement this on the Rust side — in `connect_cloud`, if `config.password` is empty and a saved password exists for that addr+username, load it from the credential store.
5. Disconnect semantics:
   - Existing **断开连接** button: disconnect and set `cloud_auto_connect = "0"` but **keep** the saved fields and the keychain password (so the form stays prefilled).
   - Add a small secondary button **忘记已保存的服务器**: deletes `cloud_saved_config`, `cloud_auto_connect`, and the keychain entry. Command `forget_saved_cloud_config` (main window only).
6. Tests (Rust): persistence after successful connect (fake credential store); no password in SQLite (assert the JSON has no `password` key and the raw value is absent from the KV); empty-password connect pulls the saved password; disconnect keeps fields but disables auto-connect; forget removes all three; keychain failure is non-fatal. Tests (frontend): form prefill and placeholder from a mocked `get_saved_cloud_config`.

---

## Bug 2 — Standalone MiniHUD is a blank window on Windows

**Symptom:** On Windows, clicking **独立 MiniHUD** opens a window that stays completely blank. (macOS works.)

**Most likely root cause:** `open_mini_hud` in `apps/piranha-desktop/src-tauri/src/commands.rs` (~line 352) is a **synchronous** `#[tauri::command] pub fn` that calls `WebviewWindowBuilder::...build()`. Tauri v2 documents that creating a webview window from a synchronous command deadlocks/blank-renders on Windows (WebView2); window creation must happen in an `async` command (or be dispatched via `app.run_on_main_thread`).

**Required fix:**
1. Make `open_mini_hud` (and `close_mini_hud`, `set_mini_hud_always_on_top` for consistency) `async` commands. Keep `require_main_window`.
2. Verify the rest of the MiniHUD path cannot also blank it on Windows, and fix what you find:
   - `src/windows/MiniHudWindow.tsx` must render its shell (title bar + three empty pool columns with an empty-state line `等待行情数据…`) even when `getLatestFrame()` returns `null` or rejects, and must catch and show IPC errors instead of throwing.
   - Check that every command/event the MiniHUD calls is allowed for the `mini-hud` window label (capabilities `src-tauri/capabilities/mini-hud.json`, and any `require_main_window` guard). `get_latest_frame` and the frame event subscription must work from the MiniHUD; linking to external terminals from the MiniHUD may stay main-only, but then the MiniHUD must not call it (or must handle the rejection).
   - Confirm `mini-hud.html` is in the production build (`vite.config.ts` rollup input already lists it — keep it) and that `dist/mini-hud.html` exists after `npm run build`.
   - Add `.background_color(...)` matching `--bg-canvas` (#0A0C0F) on the builder so a slow first paint is dark, not white.
3. Tests: a frontend test that `MiniHudWindow` renders its shell with `getLatestFrame` resolving `null` and with it rejecting. A Rust compile-level check is enough for the async change.

---

## Final report
List commits, exact test summary lines, the root cause you confirmed for bug 2 (and anything else you changed for it), and anything you could not verify (you cannot run Windows here — say so).
