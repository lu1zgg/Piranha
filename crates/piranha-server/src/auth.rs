//! `Argon2id` credential manager backed by `CoreStorage` (`kv_meta`) and per-IP
//! brute-force lockout state machine (`5` consecutive failures -> `30` minute IP ban).

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::{Arc, Mutex, MutexGuard, RwLock, RwLockReadGuard, RwLockWriteGuard};

use argon2::Argon2;
use password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use piranha_core::{CoreStorage, StorageError};
use rand_core::{OsRng, RngCore};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use thiserror::Error;

/// SQLite `kv_meta` key storing the active administrator username.
pub const KV_ADMIN_USERNAME: &str = "admin_username";

/// SQLite `kv_meta` key storing the `Argon2id` PHC password hash string.
pub const KV_ADMIN_PASSWORD_HASH: &str = "admin_password_hash";

/// Default administrator username when `PIRANHA_ADMIN_USER` is unset.
pub const DEFAULT_ADMIN_USERNAME: &str = "admin";

/// Consecutive failed authentication threshold before triggering a temporary IP ban.
pub const MAX_FAILED_ATTEMPTS: u32 = 5;

/// Temporary IP lockout duration upon reaching `MAX_FAILED_ATTEMPTS` (`30 minutes` in ms).
pub const BAN_DURATION_MS: i64 = 30 * 60 * 1_000;

/// Minimum required byte/character length when updating administrator password.
pub const MIN_PASSWORD_LEN: usize = 8;

/// Maximum permitted password byte length to prevent Argon2 DoS allocations.
const MAX_PASSWORD_LEN: usize = 256;

/// Maximum permitted username character length.
const MAX_USERNAME_CHARS: usize = 64;

/// Upper bound on tracked IP lockout records to guarantee bounded RAM on 4C4G VPS.
const MAX_LOCKOUT_ENTRIES: usize = 10_000;

const ALPHANUMERIC_CHARSET: &[u8; 62] =
    b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";

/// Errors returned during credential initialization or `change_credentials`.
#[derive(Debug, Error)]
pub enum AuthError {
    #[error("凭据存储层读写异常: {0}")]
    Storage(#[from] StorageError),

    #[error("原管理员口令校验失败")]
    InvalidOldPassword,

    #[error("新口令长度不得少于 {MIN_PASSWORD_LEN} 位且不得超过 {MAX_PASSWORD_LEN} 字节")]
    WeakNewPassword,

    #[error("管理员账号名称无效（需为 1..={MAX_USERNAME_CHARS} 个可见字符）")]
    InvalidUsername,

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
}

#[derive(Debug, Clone)]
struct IpLockoutRecord {
    failed_count: u32,
    ban_until_ms: Option<i64>,
    last_attempt_ms: i64,
}

/// Thread-safe `Argon2id` credential manager and brute-force IP lockout gate.
pub struct AuthManager {
    storage: Arc<CoreStorage>,
    credentials: RwLock<StoredCredentials>,
    update_gate: Mutex<()>,
    lockouts: Mutex<HashMap<IpAddr, IpLockoutRecord>>,
}

impl std::fmt::Debug for AuthManager {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AuthManager")
            .field("admin_username", &self.admin_username())
            .field("banned_ip_count", &self.banned_ip_count(chrono::Utc::now().timestamp_millis()))
            .finish_non_exhaustive()
    }
}

impl AuthManager {
    /// Loads existing `Argon2id` administrator credentials from `CoreStorage`, or bootstraps
    /// them on first run from `PIRANHA_ADMIN_USER` (default `"admin"`) and `PIRANHA_ADMIN_PASS`
    /// (generating a CSPRNG 16-char alphanumeric password if unset and printing a redacted
    /// one-time initialization notice to `stderr`).
    pub fn load_or_init(storage: Arc<CoreStorage>) -> Result<Self, AuthError> {
        let env_user = std::env::var("PIRANHA_ADMIN_USER").ok();
        let env_pass = std::env::var("PIRANHA_ADMIN_PASS").ok();
        let (mgr, generated_pass) =
            Self::load_or_init_with_env(storage, env_user.as_deref(), env_pass.as_deref())?;
        if generated_pass.is_some() {
            eprintln!(
                "[piranha-server] 首次启动初始化：已为管理员账号 `{}` 生成随机 16 位强口令并持久化 Argon2id 哈希（生产部署建议通过 PIRANHA_ADMIN_PASS 预设初始口令）",
                mgr.admin_username()
            );
        }
        Ok(mgr)
    }

    /// Deterministic bootstrap helper accepting explicit optional environment overrides.
    ///
    /// Returns `(AuthManager, Some(generated_password))` only when a fresh random 16-char
    /// password had to be synthesized on an uninitialized database.
    pub fn load_or_init_with_env(
        storage: Arc<CoreStorage>,
        env_user: Option<&str>,
        env_pass: Option<&str>,
    ) -> Result<(Self, Option<String>), AuthError> {
        let existing_user = storage.get_kv(KV_ADMIN_USERNAME)?;
        let existing_hash = storage.get_kv(KV_ADMIN_PASSWORD_HASH)?;

        if let (Some(u), Some(h)) = (existing_user, existing_hash) {
            let trimmed_u = u.trim().to_string();
            let trimmed_h = h.trim().to_string();
            if is_valid_username(&trimmed_u) && PasswordHash::new(&trimmed_h).is_ok() {
                return Ok((
                    Self {
                        storage,
                        credentials: RwLock::new(StoredCredentials {
                            username: trimmed_u,
                            password_hash: trimmed_h,
                        }),
                        update_gate: Mutex::new(()),
                        lockouts: Mutex::new(HashMap::new()),
                    },
                    None,
                ));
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

        let (initial_password, synthesized) = match env_pass.filter(|s| !s.is_empty()) {
            Some(explicit) => {
                if explicit.len() > MAX_PASSWORD_LEN {
                    return Err(AuthError::WeakNewPassword);
                }
                (explicit.to_string(), None)
            }
            None => {
                let generated = generate_random_alphanumeric_16();
                (generated.clone(), Some(generated))
            }
        };

        let password_hash = hash_password_argon2id(&initial_password)?;
        storage.set_kvs(&[
            (KV_ADMIN_USERNAME, &username),
            (KV_ADMIN_PASSWORD_HASH, &password_hash),
        ])?;

        Ok((
            Self {
                storage,
                credentials: RwLock::new(StoredCredentials {
                    username,
                    password_hash,
                }),
                update_gate: Mutex::new(()),
                lockouts: Mutex::new(HashMap::new()),
            },
            synthesized,
        ))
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
        if password.is_empty() || password.len() > MAX_PASSWORD_LEN {
            return Err(AuthError::WeakNewPassword);
        }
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
            }),
            update_gate: Mutex::new(()),
            lockouts: Mutex::new(HashMap::new()),
        })
    }

    /// Returns the currently configured administrator username.
    pub fn admin_username(&self) -> String {
        self.read_credentials().username.clone()
    }

    /// Returns the number of currently banned IPs at `now_ms`.
    pub fn banned_ip_count(&self, now_ms: i64) -> usize {
        let guard = self.lock_lockouts();
        guard
            .values()
            .filter(|rec| rec.ban_until_ms.map_or(false, |until| until > now_ms))
            .count()
    }

    /// Verifies `username` and `password` for `ip` at `now_ms`, enforcing the 5-attempt /
    /// 30-minute temporary IP ban state machine.
    pub fn verify_login(
        &self,
        ip: IpAddr,
        username: &str,
        password: &str,
        now_ms: i64,
    ) -> Result<(), AuthFailure> {
        let norm_ip = canonical_ip(ip);

        // 1. Pre-check active IP ban before running expensive Argon2id verification.
        {
            let mut lockouts = self.lock_lockouts();
            if let Some(rec) = lockouts.get_mut(&norm_ip) {
                if let Some(until_ms) = rec.ban_until_ms {
                    if until_ms > now_ms {
                        return Err(AuthFailure::IpTemporarilyBanned {
                            remaining_secs: remaining_ban_secs(until_ms, now_ms),
                        });
                    }
                    // Previous ban window has expired; reset cleanly.
                    lockouts.remove(&norm_ip);
                }
            }
        }

        // 2. Snapshot stored credentials and run constant-time Argon2id + username verification
        // outside the IP lockout mutex so legitimate clients from other IPs never block.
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

        // 3. Atomically update per-IP failure state (re-checking ban in case of parallel burst).
        let mut lockouts = self.lock_lockouts();
        if let Some(rec) = lockouts.get(&norm_ip) {
            if let Some(until_ms) = rec.ban_until_ms {
                if until_ms > now_ms {
                    return Err(AuthFailure::IpTemporarilyBanned {
                        remaining_secs: remaining_ban_secs(until_ms, now_ms),
                    });
                }
            }
        }

        if authenticated {
            lockouts.remove(&norm_ip);
            return Ok(());
        }

        evict_stale_lockouts_if_full(&mut lockouts, now_ms);
        let entry = lockouts.entry(norm_ip).or_insert(IpLockoutRecord {
            failed_count: 0,
            ban_until_ms: None,
            last_attempt_ms: now_ms,
        });
        if entry.ban_until_ms.map_or(false, |until| until <= now_ms) {
            entry.failed_count = 0;
            entry.ban_until_ms = None;
        }
        entry.failed_count = entry.failed_count.saturating_add(1);
        entry.last_attempt_ms = now_ms;

        if entry.failed_count >= MAX_FAILED_ATTEMPTS {
            let until_ms = now_ms.saturating_add(BAN_DURATION_MS);
            entry.ban_until_ms = Some(until_ms);
            Err(AuthFailure::IpTemporarilyBanned {
                remaining_secs: remaining_ban_secs(until_ms, now_ms),
            })
        } else {
            let attempts_remaining = MAX_FAILED_ATTEMPTS.saturating_sub(entry.failed_count);
            Err(AuthFailure::InvalidCredentials { attempts_remaining })
        }
    }

    /// Validates `old_password`, enforces `new_password.len() >= 8`, and atomically updates
    /// the `Argon2id` hash and optional `new_username` in both SQLite (`CoreStorage`) and memory.
    pub fn change_credentials(
        &self,
        new_username: Option<String>,
        old_password: &str,
        new_password: &str,
    ) -> Result<(), AuthError> {
        let _serial = self.lock_update_gate();

        if new_password.len() < MIN_PASSWORD_LEN
            || new_password.len() > MAX_PASSWORD_LEN
            || new_password.trim().is_empty()
        {
            return Err(AuthError::WeakNewPassword);
        }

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

        let mut guard = self.write_credentials();
        guard.username = target_username;
        guard.password_hash = new_hash;
        Ok(())
    }

    /// Clears all IP failure counters and temporary bans, returning the number of cleared entries.
    pub fn clear_banned_ips(&self) -> usize {
        let mut lockouts = self.lock_lockouts();
        let cleared = lockouts.len();
        lockouts.clear();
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

    fn lock_lockouts(&self) -> MutexGuard<'_, HashMap<IpAddr, IpLockoutRecord>> {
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

fn evict_stale_lockouts_if_full(
    lockouts: &mut HashMap<IpAddr, IpLockoutRecord>,
    now_ms: i64,
) {
    if lockouts.len() < MAX_LOCKOUT_ENTRIES {
        return;
    }
    lockouts.retain(|_, rec| {
        rec.ban_until_ms.map_or(
            now_ms.saturating_sub(rec.last_attempt_ms) < BAN_DURATION_MS,
            |until| until > now_ms,
        )
    });
    if lockouts.len() >= MAX_LOCKOUT_ENTRIES {
        if let Some((&oldest_ip, _)) = lockouts.iter().min_by_key(|(_, rec)| rec.last_attempt_ms) {
            lockouts.remove(&oldest_ip);
        }
    }
}

fn generate_random_alphanumeric_16() -> String {
    let mut out = String::with_capacity(16);
    let mut buf = [0u8; 32];
    while out.len() < 16 {
        OsRng.fill_bytes(&mut buf);
        for &b in &buf {
            // 248 == 62 * 4: unbiased rejection sampling over 62 alphanumeric ASCII chars.
            if b < 248 {
                out.push(ALPHANUMERIC_CHARSET[(b % 62) as usize] as char);
                if out.len() == 16 {
                    break;
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{Ipv4Addr, Ipv6Addr};

    #[test]
    fn bootstrap_random_and_sqlite_persistence_roundtrip() {
        let storage = Arc::new(CoreStorage::open_in_memory().unwrap());
        let (auth1, generated) = AuthManager::load_or_init_with_env(storage.clone(), None, None).unwrap();
        let gen_pass = generated.expect("should synthesize 16-char password when PIRANHA_ADMIN_PASS unset");
        assert_eq!(gen_pass.len(), 16);
        assert!(gen_pass.chars().all(|c| c.is_ascii_alphanumeric()));
        assert_eq!(auth1.admin_username(), "admin");

        let stored_hash = storage.get_kv(KV_ADMIN_PASSWORD_HASH).unwrap().unwrap();
        assert!(stored_hash.starts_with("$argon2id$"));
        assert!(!stored_hash.contains(&gen_pass));

        let ip = IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1));
        assert!(auth1.verify_login(ip, "admin", &gen_pass, 1_000_000).is_ok());

        // Re-loading from the same SQLite DB reuses the persisted Argon2id hash without regenerating.
        let (auth2, regen) = AuthManager::load_or_init_with_env(
            storage,
            Some("ignored_on_reload"),
            Some("ignored_pass_on_reload"),
        )
        .unwrap();
        assert!(regen.is_none());
        assert_eq!(auth2.admin_username(), "admin");
        assert!(auth2.verify_login(ip, "admin", &gen_pass, 1_000_500).is_ok());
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
}
