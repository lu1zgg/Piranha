//! `Argon2id` credential manager backed by `CoreStorage` (`kv_meta`), persistent Ed25519
//! server identity keypair bootstrap, credential-generation session revocation, and per-IP
//! brute-force lockout state machine (`5` consecutive failures -> `30` minute IP ban) with
//! active bans strictly isolated from evictable failure counters.

use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap};
use std::net::IpAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, RwLock, RwLockReadGuard, RwLockWriteGuard};

use argon2::Argon2;
use password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use piranha_core::{CoreStorage, StorageError};
use piranha_proto::ServerIdentityKeypair;
use rand_core::OsRng;
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use thiserror::Error;

/// SQLite `kv_meta` key storing the active administrator username.
pub const KV_ADMIN_USERNAME: &str = "admin_username";

/// SQLite `kv_meta` key storing the `Argon2id` PHC password hash string.
pub const KV_ADMIN_PASSWORD_HASH: &str = "admin_password_hash";

/// SQLite `kv_meta` key storing the persistent 32-byte Ed25519 server identity seed (64-char hex).
pub const KV_SERVER_IDENTITY_SEED_HEX: &str = "server_identity_seed_hex";

/// Default administrator username when `PIRANHA_ADMIN_USER` is unset.
pub const DEFAULT_ADMIN_USERNAME: &str = "admin";

/// Consecutive failed authentication threshold before triggering a temporary IP ban.
pub const MAX_FAILED_ATTEMPTS: u32 = 5;

/// Temporary IP lockout duration upon reaching `MAX_FAILED_ATTEMPTS` (`30 minutes` in ms).
pub const BAN_DURATION_MS: i64 = 30 * 60 * 1_000;

/// Minimum required character length for administrator passwords (bootstrap & rotation).
pub const MIN_PASSWORD_LEN: usize = 8;

/// Maximum permitted password byte length to prevent Argon2 DoS allocations.
const MAX_PASSWORD_LEN: usize = 256;

/// Maximum permitted username character length.
const MAX_USERNAME_CHARS: usize = 64;

/// Upper bound on tracked pre-ban IP failure counters to guarantee bounded RAM on 4C4G VPS.
/// Active unexpired bans are stored separately and NEVER evicted to make room for failure counters.
const MAX_FAILURE_COUNTER_ENTRIES: usize = 10_000;

/// Hard upper bound on simultaneously active IP bans (`M1` hardening).
/// When saturated with unexpired bans, new failing IPs fail closed without evicting existing bans.
const MAX_ACTIVE_BANS: usize = 10_000;

/// Fail-closed backoff seconds when `active_bans` reaches `MAX_ACTIVE_BANS`.
const BAN_TABLE_SATURATED_BACKOFF_SECS: u64 = 60;

/// Loads the persistent Ed25519 server identity keypair from `CoreStorage` (`kv_meta`), or
/// generates and atomically persists a fresh CSPRNG 32-byte seed on first launch.
pub fn load_or_init_server_identity(
    storage: &CoreStorage,
) -> Result<ServerIdentityKeypair, StorageError> {
    if let Some(existing_hex) = storage.get_kv(KV_SERVER_IDENTITY_SEED_HEX)? {
        if let Ok(kp) = ServerIdentityKeypair::from_seed_hex(&existing_hex) {
            return Ok(kp);
        }
    }
    let kp = ServerIdentityKeypair::generate();
    storage.set_kv(KV_SERVER_IDENTITY_SEED_HEX, &kp.to_seed_hex())?;
    Ok(kp)
}

/// Errors returned during credential initialization or `change_credentials`.
#[derive(Debug, Error)]
pub enum AuthError {
    #[error("凭据存储层读写异常: {0}")]
    Storage(#[from] StorageError),

    #[error("原管理员口令校验失败")]
    InvalidOldPassword,

    #[error("口令不满足安全策略：长度需为 {MIN_PASSWORD_LEN}..={MAX_PASSWORD_LEN} 且禁止首尾空格或控制字符")]
    WeakNewPassword,

    #[error("管理员账号名称无效（需为 1..={MAX_USERNAME_CHARS} 个可见字符）")]
    InvalidUsername,

    #[error("首次启动未检测到管理员凭据，请先通过环境变量 PIRANHA_ADMIN_PASS 配置初始强口令（至少 {MIN_PASSWORD_LEN} 位且不含首尾空格或控制字符）")]
    MissingBootstrapPassword,

    #[error("Argon2id 哈希计算异常: {0}")]
    HashError(String),
}

/// Login verification rejection reason.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum AuthFailure {
    #[error("登录失败次数过多，当前 IP 已临时封禁（剩余 {remaining_secs} 秒）")]
    IpTemporarilyBanned { remaining_secs: u64 },

    #[error("管理员账号或口令错误（剩余 {attempts_remaining} 次尝试机会）")]
    InvalidCredentials { attempts_remaining: u32 },
}

#[derive(Clone)]
struct StoredCredentials {
    username: String,
    password_hash: String,
    generation: u64,
}

#[derive(Debug, Clone)]
struct FailureRecord {
    failed_count: u32,
    last_attempt_ms: i64,
}

#[derive(Debug, Default)]
struct LockoutState {
    /// Active IP bans (`ip -> ban_until_ms`). Unexpired bans are NEVER evicted by failure-counter floods.
    active_bans: HashMap<IpAddr, i64>,
    /// Min-heap of `(ban_until_ms, ip)` for amortized `O(log N)` expiration pruning under mutex.
    ban_expiry_queue: BinaryHeap<Reverse<(i64, IpAddr)>>,
    /// Bounded evictable per-IP consecutive failure counters (`<= MAX_FAILURE_COUNTER_ENTRIES`).
    failure_counters: HashMap<IpAddr, FailureRecord>,
}

impl LockoutState {
    fn prune_expired_bans(&mut self, now_ms: i64) {
        while let Some(&Reverse((until_ms, ip))) = self.ban_expiry_queue.peek() {
            if until_ms > now_ms {
                break;
            }
            self.ban_expiry_queue.pop();
            if self.active_bans.get(&ip).copied() == Some(until_ms) {
                self.active_bans.remove(&ip);
            }
        }
    }

    fn insert_ban(&mut self, ip: IpAddr, until_ms: i64) {
        self.active_bans.insert(ip, until_ms);
        self.ban_expiry_queue.push(Reverse((until_ms, ip)));
    }
}

/// Thread-safe `Argon2id` credential manager, credential generation tracker, and brute-force IP lockout gate.
pub struct AuthManager {
    storage: Arc<CoreStorage>,
    credentials: RwLock<StoredCredentials>,
    credential_generation: AtomicU64,
    update_gate: Mutex<()>,
    lockouts: Mutex<LockoutState>,
}

impl std::fmt::Debug for AuthManager {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AuthManager")
            .field("admin_username", &self.admin_username())
            .field("credential_generation", &self.credential_generation())
            .field(
                "banned_ip_count",
                &self.banned_ip_count(chrono::Utc::now().timestamp_millis()),
            )
            .finish_non_exhaustive()
    }
}

/// Enforces uniform password policy across BOTH first-run bootstrap (`PIRANHA_ADMIN_PASS`) and
/// credential rotation (`change_credentials`): `>= 8` chars, `<= 256` bytes, no leading/trailing
/// whitespace, and no control characters (`\r`, `\n`, `\t`, `\0`, etc.).
pub fn validate_password_policy(password: &str) -> Result<(), AuthError> {
    if password.chars().count() < MIN_PASSWORD_LEN || password.len() > MAX_PASSWORD_LEN {
        return Err(AuthError::WeakNewPassword);
    }
    if password.trim() != password || password.chars().any(|c| c.is_control()) {
        return Err(AuthError::WeakNewPassword);
    }
    Ok(())
}

impl AuthManager {
    /// Loads existing `Argon2id` administrator credentials from `CoreStorage`, or bootstraps
    /// them on first run from `PIRANHA_ADMIN_USER` (default `"admin"`) and mandatory
    /// `PIRANHA_ADMIN_PASS`. Fails closed (`MissingBootstrapPassword`) if uninitialized without
    /// an explicit provisioned password (`L2`).
    pub fn load_or_init(storage: Arc<CoreStorage>) -> Result<Self, AuthError> {
        let env_user = std::env::var("PIRANHA_ADMIN_USER").ok();
        let env_pass = std::env::var("PIRANHA_ADMIN_PASS").ok();
        Self::load_or_init_with_env(storage, env_user.as_deref(), env_pass.as_deref())
    }

    /// Deterministic bootstrap helper accepting explicit optional environment overrides.
    pub fn load_or_init_with_env(
        storage: Arc<CoreStorage>,
        env_user: Option<&str>,
        env_pass: Option<&str>,
    ) -> Result<Self, AuthError> {
        let existing_user = storage.get_kv(KV_ADMIN_USERNAME)?;
        let existing_hash = storage.get_kv(KV_ADMIN_PASSWORD_HASH)?;

        if let (Some(u), Some(h)) = (existing_user, existing_hash) {
            let trimmed_u = u.trim().to_string();
            let trimmed_h = h.trim().to_string();
            if is_valid_username(&trimmed_u) && PasswordHash::new(&trimmed_h).is_ok() {
                return Ok(Self {
                    storage,
                    credentials: RwLock::new(StoredCredentials {
                        username: trimmed_u,
                        password_hash: trimmed_h,
                        generation: 1,
                    }),
                    credential_generation: AtomicU64::new(1),
                    update_gate: Mutex::new(()),
                    lockouts: Mutex::new(LockoutState::default()),
                });
            }
        }

        let username = env_user
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(DEFAULT_ADMIN_USERNAME)
            .to_string();
        if !is_valid_username(&username) {
            return Err(AuthError::InvalidUsername);
        }

        let initial_password = match env_pass {
            Some(explicit) if !explicit.is_empty() => {
                validate_password_policy(explicit)?;
                explicit
            }
            _ => return Err(AuthError::MissingBootstrapPassword),
        };

        let password_hash = hash_password_argon2id(initial_password)?;
        storage.set_kvs(&[
            (KV_ADMIN_USERNAME, &username),
            (KV_ADMIN_PASSWORD_HASH, &password_hash),
        ])?;

        Ok(Self {
            storage,
            credentials: RwLock::new(StoredCredentials {
                username,
                password_hash,
                generation: 1,
            }),
            credential_generation: AtomicU64::new(1),
            update_gate: Mutex::new(()),
            lockouts: Mutex::new(LockoutState::default()),
        })
    }

    /// Initializes or overwrites administrator credentials explicitly (convenient for isolated tests).
    pub fn new_with_credentials(
        storage: Arc<CoreStorage>,
        username: &str,
        password: &str,
    ) -> Result<Self, AuthError> {
        let trimmed_user = username.trim();
        if !is_valid_username(trimmed_user) {
            return Err(AuthError::InvalidUsername);
        }
        validate_password_policy(password)?;
        let password_hash = hash_password_argon2id(password)?;
        storage.set_kvs(&[
            (KV_ADMIN_USERNAME, trimmed_user),
            (KV_ADMIN_PASSWORD_HASH, &password_hash),
        ])?;
        Ok(Self {
            storage,
            credentials: RwLock::new(StoredCredentials {
                username: trimmed_user.to_string(),
                password_hash,
                generation: 1,
            }),
            credential_generation: AtomicU64::new(1),
            update_gate: Mutex::new(()),
            lockouts: Mutex::new(LockoutState::default()),
        })
    }

    /// Returns the currently configured administrator username.
    pub fn admin_username(&self) -> String {
        self.read_credentials().username.clone()
    }

    /// Returns the active monotonic credential generation (incremented on every `change_credentials`).
    pub fn credential_generation(&self) -> u64 {
        self.credential_generation.load(Ordering::SeqCst)
    }

    /// Fast lock-bounded check whether `ip` is currently under an active temporary ban at `now_ms`.
    /// Returns `Some(remaining_secs)` if banned, or `None` if permitted.
    pub fn is_ip_banned(&self, ip: IpAddr, now_ms: i64) -> Option<u64> {
        let norm_ip = canonical_ip(ip);
        let mut lockouts = self.lock_lockouts();
        if let Some(&until_ms) = lockouts.active_bans.get(&norm_ip) {
            if until_ms > now_ms {
                return Some(remaining_ban_secs(until_ms, now_ms));
            }
            lockouts.active_bans.remove(&norm_ip);
        }
        None
    }

    /// Returns the number of currently banned IPs at `now_ms`.
    pub fn banned_ip_count(&self, now_ms: i64) -> usize {
        let guard = self.lock_lockouts();
        guard
            .active_bans
            .values()
            .filter(|&&until| until > now_ms)
            .count()
    }

    /// Verifies `username` and `password` for `ip` at `now_ms`, enforcing the 5-attempt /
    /// 30-minute temporary IP ban state machine.
    ///
    /// Returns `Ok(verified_generation)` bound atomically to the exact credential snapshot that
    /// passed `Argon2id` verification (`R1`), preventing a racing password rotation from stamping
    /// an old-password login with the new generation.
    pub fn verify_login(
        &self,
        ip: IpAddr,
        username: &str,
        password: &str,
        now_ms: i64,
    ) -> Result<u64, AuthFailure> {
        let norm_ip = canonical_ip(ip);

        // 1. Pre-check active IP ban before running expensive Argon2id verification.
        if let Some(remaining_secs) = self.is_ip_banned(norm_ip, now_ms) {
            return Err(AuthFailure::IpTemporarilyBanned { remaining_secs });
        }

        // 2. Atomically snapshot `(username, password_hash, generation)` and run constant-time
        // Argon2id + username verification outside the IP lockout mutex.
        let creds = self.read_credentials().clone();
        let password_slice = if password.len() <= MAX_PASSWORD_LEN {
            password.as_bytes()
        } else {
            b""
        };
        let password_length_valid = !password.is_empty() && password.len() <= MAX_PASSWORD_LEN;
        let pass_ok = match PasswordHash::new(&creds.password_hash) {
            Ok(parsed) => {
                Argon2::default()
                    .verify_password(password_slice, &parsed)
                    .is_ok()
                    && password_length_valid
            }
            Err(_) => false,
        };
        let user_ok = constant_time_str_eq(username.trim(), &creds.username);
        let authenticated = pass_ok && user_ok;

        // 3. Atomically update per-IP failure state (re-checking active ban in case of parallel burst).
        let mut lockouts = self.lock_lockouts();
        lockouts.prune_expired_bans(now_ms);
        if let Some(&until_ms) = lockouts.active_bans.get(&norm_ip) {
            if until_ms > now_ms {
                return Err(AuthFailure::IpTemporarilyBanned {
                    remaining_secs: remaining_ban_secs(until_ms, now_ms),
                });
            }
            lockouts.active_bans.remove(&norm_ip);
        }

        if authenticated {
            lockouts.failure_counters.remove(&norm_ip);
            return Ok(creds.generation);
        }

        // M1 fail-closed capacity guard: never evict unexpired active bans when full.
        if lockouts.active_bans.len() >= MAX_ACTIVE_BANS {
            return Err(AuthFailure::IpTemporarilyBanned {
                remaining_secs: BAN_TABLE_SATURATED_BACKOFF_SECS,
            });
        }

        evict_stale_failure_counters_if_full(&mut lockouts.failure_counters, now_ms);

        let entry = lockouts
            .failure_counters
            .entry(norm_ip)
            .or_insert(FailureRecord {
                failed_count: 0,
                last_attempt_ms: now_ms,
            });
        entry.failed_count = entry.failed_count.saturating_add(1);
        entry.last_attempt_ms = now_ms;

        if entry.failed_count >= MAX_FAILED_ATTEMPTS {
            let until_ms = now_ms.saturating_add(BAN_DURATION_MS);
            lockouts.failure_counters.remove(&norm_ip);
            lockouts.insert_ban(norm_ip, until_ms);
            Err(AuthFailure::IpTemporarilyBanned {
                remaining_secs: remaining_ban_secs(until_ms, now_ms),
            })
        } else {
            let attempts_remaining = MAX_FAILED_ATTEMPTS.saturating_sub(entry.failed_count);
            Err(AuthFailure::InvalidCredentials { attempts_remaining })
        }
    }

    /// Validates `old_password`, enforces `validate_password_policy(new_password)`, atomically updates
    /// the `Argon2id` hash, optional `new_username`, and `generation` in SQLite (`CoreStorage`) and
    /// memory, returning the new monotonic `credential_generation` (`R1`).
    pub fn change_credentials(
        &self,
        new_username: Option<String>,
        old_password: &str,
        new_password: &str,
    ) -> Result<u64, AuthError> {
        let _serial = self.lock_update_gate();

        validate_password_policy(new_password)?;

        let current = self.read_credentials().clone();
        let target_username = match new_username {
            Some(raw) => {
                let trimmed = raw.trim().to_string();
                if !is_valid_username(&trimmed) {
                    return Err(AuthError::InvalidUsername);
                }
                trimmed
            }
            None => current.username.clone(),
        };

        if old_password.is_empty() || old_password.len() > MAX_PASSWORD_LEN {
            return Err(AuthError::InvalidOldPassword);
        }
        let parsed = PasswordHash::new(&current.password_hash)
            .map_err(|e| AuthError::HashError(e.to_string()))?;
        Argon2::default()
            .verify_password(old_password.as_bytes(), &parsed)
            .map_err(|_| AuthError::InvalidOldPassword)?;

        let new_hash = hash_password_argon2id(new_password)?;
        self.storage.set_kvs(&[
            (KV_ADMIN_USERNAME, &target_username),
            (KV_ADMIN_PASSWORD_HASH, &new_hash),
        ])?;

        let new_gen = {
            let mut guard = self.write_credentials();
            guard.username = target_username;
            guard.password_hash = new_hash;
            guard.generation = guard.generation.saturating_add(1);
            let g = guard.generation;
            self.credential_generation.store(g, Ordering::SeqCst);
            g
        };
        Ok(new_gen)
    }

    /// Clears all IP failure counters and temporary bans, returning the total cleared entry count.
    pub fn clear_banned_ips(&self) -> usize {
        let mut lockouts = self.lock_lockouts();
        let cleared = lockouts.active_bans.len() + lockouts.failure_counters.len();
        lockouts.active_bans.clear();
        lockouts.ban_expiry_queue.clear();
        lockouts.failure_counters.clear();
        cleared
    }

    fn read_credentials(&self) -> RwLockReadGuard<'_, StoredCredentials> {
        match self.credentials.read() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        }
    }

    fn write_credentials(&self) -> RwLockWriteGuard<'_, StoredCredentials> {
        match self.credentials.write() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        }
    }

    fn lock_update_gate(&self) -> MutexGuard<'_, ()> {
        match self.update_gate.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        }
    }

    fn lock_lockouts(&self) -> MutexGuard<'_, LockoutState> {
        match self.lockouts.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        }
    }
}

fn hash_password_argon2id(password: &str) -> Result<String, AuthError> {
    let salt = SaltString::generate(&mut OsRng);
    let phc = Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .map_err(|e| AuthError::HashError(e.to_string()))?
        .to_string();
    Ok(phc)
}

#[inline]
fn is_valid_username(username: &str) -> bool {
    let char_count = username.chars().count();
    (1..=MAX_USERNAME_CHARS).contains(&char_count)
        && !username.chars().any(|c| c.is_control())
}

#[inline]
fn constant_time_str_eq(a: &str, b: &str) -> bool {
    let da = Sha256::digest(a.as_bytes());
    let db = Sha256::digest(b.as_bytes());
    bool::from(da.as_slice().ct_eq(db.as_slice()))
}

#[inline]
fn canonical_ip(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V4(v4) => IpAddr::V4(v4),
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => IpAddr::V4(v4),
            None => IpAddr::V6(v6),
        },
    }
}

#[inline]
fn remaining_ban_secs(until_ms: i64, now_ms: i64) -> u64 {
    let delta_ms = until_ms.saturating_sub(now_ms);
    ((delta_ms.saturating_add(999)) / 1_000).max(1) as u64
}

fn evict_stale_failure_counters_if_full(
    counters: &mut HashMap<IpAddr, FailureRecord>,
    now_ms: i64,
) {
    if counters.len() < MAX_FAILURE_COUNTER_ENTRIES {
        return;
    }
    counters.retain(|_, rec| now_ms.saturating_sub(rec.last_attempt_ms) < BAN_DURATION_MS);
    if counters.len() >= MAX_FAILURE_COUNTER_ENTRIES {
        if let Some((&oldest_ip, _)) = counters.iter().min_by_key(|(_, rec)| rec.last_attempt_ms) {
            counters.remove(&oldest_ip);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{Ipv4Addr, Ipv6Addr};

    #[test]
    fn bootstrap_requires_explicit_password_and_persists_argon2_hash() {
        let storage = Arc::new(CoreStorage::open_in_memory().unwrap());
        // L2: Uninitialized DB without explicit bootstrap password fails closed instead of discarding a random secret.
        assert!(matches!(
            AuthManager::load_or_init_with_env(storage.clone(), None, None),
            Err(AuthError::MissingBootstrapPassword)
        ));
        assert!(matches!(
            AuthManager::load_or_init_with_env(storage.clone(), Some("admin"), Some("")),
            Err(AuthError::MissingBootstrapPassword)
        ));

        let auth1 =
            AuthManager::load_or_init_with_env(storage.clone(), Some("admin"), Some("DragonInit#2026"))
                .unwrap();
        assert_eq!(auth1.admin_username(), "admin");

        let stored_hash = storage.get_kv(KV_ADMIN_PASSWORD_HASH).unwrap().unwrap();
        assert!(stored_hash.starts_with("$argon2id$"));
        assert!(!stored_hash.contains("DragonInit#2026"));

        let ip = IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1));
        assert_eq!(
            auth1
                .verify_login(ip, "admin", "DragonInit#2026", 1_000_000)
                .unwrap(),
            1
        );

        // Re-loading from the same SQLite DB reuses the persisted Argon2id hash without needing env pass.
        let auth2 = AuthManager::load_or_init_with_env(storage, None, None).unwrap();
        assert_eq!(auth2.admin_username(), "admin");
        assert_eq!(
            auth2
                .verify_login(ip, "admin", "DragonInit#2026", 1_000_500)
                .unwrap(),
            1
        );
    }

    #[test]
    fn brute_force_ip_lockout_expiry_and_credential_update() {
        let storage = Arc::new(CoreStorage::open_in_memory().unwrap());
        let auth = AuthManager::new_with_credentials(storage.clone(), "chief", "Dragon8888").unwrap();
        let ip_v4 = IpAddr::V4(Ipv4Addr::new(113, 108, 12, 34));
        let ip_v6_mapped = IpAddr::V6(Ipv6Addr::new(0, 0, 0, 0, 0, 0xffff, 0x716c, 0x0c22));
        let other_ip = IpAddr::V4(Ipv4Addr::new(14, 17, 22, 99));

        let t0 = 1_764_560_000_000_i64;
        for attempt in 1..=4 {
            let err = auth.verify_login(ip_v4, "chief", "wrong_pass", t0 + attempt * 100).unwrap_err();
            assert_eq!(
                err,
                AuthFailure::InvalidCredentials {
                    attempts_remaining: 5 - attempt as u32
                }
            );
        }

        // 5th failure via IPv4-mapped IPv6 triggers 30-minute ban on canonical IPv4 address!
        let err5 = auth.verify_login(ip_v6_mapped, "chief", "wrong_pass", t0 + 500).unwrap_err();
        assert_eq!(err5, AuthFailure::IpTemporarilyBanned { remaining_secs: 1800 });

        // 6th attempt with CORRECT password during ban window still fails!
        let err6 = auth.verify_login(ip_v4, "chief", "Dragon8888", t0 + 60_500).unwrap_err();
        assert_eq!(err6, AuthFailure::IpTemporarilyBanned { remaining_secs: 1740 });

        // Unrelated IP can still authenticate normally.
        assert!(auth.verify_login(other_ip, "chief", "Dragon8888", t0 + 60_500).is_ok());

        // After 30 minutes elapse, ban expires naturally.
        assert!(auth.verify_login(ip_v4, "chief", "Dragon8888", t0 + 500 + BAN_DURATION_MS).is_ok());

        // Credential change enforces old password + >= 8 chars and persists to SQLite.
        assert!(matches!(
            auth.change_credentials(None, "bad_old", "NewDragon999"),
            Err(AuthError::InvalidOldPassword)
        ));
        assert!(matches!(
            auth.change_credentials(None, "Dragon8888", "short77"),
            Err(AuthError::WeakNewPassword)
        ));
        auth.change_credentials(Some("dragon_master".into()), "Dragon8888", "NewDragon999")
            .unwrap();
        assert_eq!(auth.admin_username(), "dragon_master");
        assert!(auth.verify_login(other_ip, "chief", "Dragon8888", t0 + 2_000_000).is_err());
        assert!(auth.verify_login(other_ip, "dragon_master", "NewDragon999", t0 + 2_000_100).is_ok());
    }

    #[test]
    fn active_ban_survives_10000_failure_counter_flood_and_policies_enforced() {
        let storage = Arc::new(CoreStorage::open_in_memory().unwrap());

        // H1: Server identity keypair persists in kv_meta and reloads identically
        let id1 = load_or_init_server_identity(&storage).unwrap();
        let id2 = load_or_init_server_identity(&storage).unwrap();
        assert_eq!(id1.public_key_bytes(), id2.public_key_bytes());
        assert_eq!(id1.fingerprint_hex(), id2.fingerprint_hex());

        // L2: Bootstrap rejects weak / whitespace / control passwords identically to change_credentials
        for bad_pw in ["short7", " leadingSpace", "trailingSpace ", "ctrl\npass123", "tab\tpass123"] {
            let fresh = Arc::new(CoreStorage::open_in_memory().unwrap());
            assert!(
                matches!(
                    AuthManager::load_or_init_with_env(fresh, Some("admin"), Some(bad_pw)),
                    Err(AuthError::WeakNewPassword)
                ),
                "bootstrap must reject weak password `{bad_pw:?}`"
            );
        }

        let auth = AuthManager::new_with_credentials(storage, "chief", "Dragon8888").unwrap();
        assert_eq!(auth.credential_generation(), 1);
        let attacker_ip = IpAddr::V4(Ipv4Addr::new(198, 51, 100, 77));
        let t0 = 1_764_560_000_000_i64;

        // Ban attacker_ip via 5 failed attempts
        for i in 1..=5 {
            let _ = auth.verify_login(attacker_ip, "chief", "wrong_pass", t0 + i * 10);
        }
        assert!(auth.is_ip_banned(attacker_ip, t0 + 100).is_some());

        // M1: Flood failure_counters with 10,500 distinct spoofed IPs -> triggers eviction repeatedly
        {
            let mut guard = auth.lock_lockouts();
            for idx in 0u32..10_500 {
                let flood_ip = IpAddr::V4(Ipv4Addr::new(
                    10,
                    ((idx >> 16) & 0xFF) as u8,
                    ((idx >> 8) & 0xFF) as u8,
                    (idx & 0xFF) as u8,
                ));
                evict_stale_failure_counters_if_full(
                    &mut guard.failure_counters,
                    t0 + 1_000 + i64::from(idx),
                );
                guard.failure_counters.insert(
                    flood_ip,
                    FailureRecord {
                        failed_count: 1,
                        last_attempt_ms: t0 + 1_000 + i64::from(idx),
                    },
                );
            }
            assert!(guard.failure_counters.len() <= MAX_FAILURE_COUNTER_ENTRIES);
            assert!(guard.active_bans.contains_key(&attacker_ip));
        }

        // Active ban MUST survive the 10,500-entry failure-counter flood!
        assert!(auth.is_ip_banned(attacker_ip, t0 + 20_000).is_some());
        assert!(matches!(
            auth.verify_login(attacker_ip, "chief", "Dragon8888", t0 + 20_000),
            Err(AuthFailure::IpTemporarilyBanned { .. })
        ));

        // M2: change_credentials increments credential_generation
        auth.change_credentials(None, "Dragon8888", "RotatedDragon#2026")
            .unwrap();
        assert_eq!(auth.credential_generation(), 2);
    }
}
