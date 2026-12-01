//! `piranha-server`: Zero-WebUI, Zero-HTTP `PRNH` encrypted binary TCP daemon
//! for the Guangzhou Volcengine 4C4G Linux VPS.
//!
//! Provides:
//! - `auth`: `Argon2id` credential persistence in SQLite (`kv_meta`) and per-IP
//!   brute-force lockout (`5` consecutive failures -> `30` minute temporary IP ban).
//! - `tcp_server`: Strict Zero-HTTP anti-probe gate (`0` response bytes on non-`PRNH`
//!   traffic), X25519 ephemeral forward-secret handshake, monotonic directional
//!   ChaCha20-Poly1305 + Zstd + MsgPack framing, real-time `RadarFrame` streaming,
//!   Time-Machine queries, residential-IP static dictionary upload, and 6-module Admin RPC.

pub mod auth;
pub mod tcp_server;

pub use auth::{
    load_or_init_server_identity, validate_password_policy, AuthError, AuthFailure, AuthManager,
    BAN_DURATION_MS, DEFAULT_ADMIN_USERNAME, KV_ADMIN_PASSWORD_HASH, KV_ADMIN_USERNAME,
    KV_SERVER_IDENTITY_SEED_HEX, MAX_FAILED_ATTEMPTS, MIN_PASSWORD_LEN,
};
pub use tcp_server::{
    PiranhaTcpServer, ServerConfig, ServerError, DEFAULT_BIND_ADDR, MAX_CONCURRENT_AUTH_WORK,
    MAX_INFLIGHT_CIPHERTEXT_BYTES, MAX_PRE_AUTH_PER_IP,
};
