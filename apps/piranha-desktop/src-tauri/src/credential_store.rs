//! OS credential store abstraction for persisting cloud login secrets outside SQLite/files/logs.
//!
//! Production uses the `keyring` crate (macOS Keychain / Windows Credential Manager / Linux Secret
//! Service) scoped to service `com.piranha.workstation` and account `cloud:{canonical_addr}:{username}`.
//! Tests can substitute an in-memory implementation via `CredentialStore`.

use std::collections::HashMap;
use std::sync::Mutex;

/// OS credential service identifier for Piranha desktop.
pub const CREDENTIAL_SERVICE: &str = "com.piranha.workstation";

/// Formats the canonical credential account key for a cloud server login.
#[inline]
pub fn cloud_account_key(canonical_addr: &str, username: &str) -> String {
    format!("cloud:{canonical_addr}:{}", username.trim())
}

/// Abstract OS credential store (`get` / `set` / `delete`).
pub trait CredentialStore: Send + Sync {
    fn get(&self, service: &str, account: &str) -> Result<Option<String>, String>;
    fn set(&self, service: &str, account: &str, secret: &str) -> Result<(), String>;
    fn delete(&self, service: &str, account: &str) -> Result<(), String>;
}

/// Production `CredentialStore` backed by the OS keyring (`keyring` v3).
#[derive(Debug, Default, Clone, Copy)]
pub struct KeyringCredentialStore;

impl CredentialStore for KeyringCredentialStore {
    fn get(&self, service: &str, account: &str) -> Result<Option<String>, String> {
        let entry = keyring::Entry::new(service, account).map_err(|e| e.to_string())?;
        match entry.get_password() {
            Ok(secret) => Ok(Some(secret)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(err) => Err(err.to_string()),
        }
    }

    fn set(&self, service: &str, account: &str, secret: &str) -> Result<(), String> {
        let entry = keyring::Entry::new(service, account).map_err(|e| e.to_string())?;
        entry.set_password(secret).map_err(|e| e.to_string())
    }

    fn delete(&self, service: &str, account: &str) -> Result<(), String> {
        let entry = keyring::Entry::new(service, account).map_err(|e| e.to_string())?;
        match entry.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(err) => Err(err.to_string()),
        }
    }
}

/// Thread-safe in-memory fake `CredentialStore` for deterministic offline unit/integration tests.
#[derive(Default)]
pub struct InMemoryCredentialStore {
    entries: Mutex<HashMap<(String, String), String>>,
    fail_writes: Mutex<bool>,
}

impl InMemoryCredentialStore {
    pub fn new() -> Self {
        Self::default()
    }

    /// Configures whether `set` should simulate an OS keychain write error.
    pub fn set_fail_writes(&self, fail: bool) {
        if let Ok(mut g) = self.fail_writes.lock() {
            *g = fail;
        }
    }
}

impl std::fmt::Debug for InMemoryCredentialStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let count = self.entries.lock().map(|g| g.len()).unwrap_or(0);
        f.debug_struct("InMemoryCredentialStore")
            .field("entry_count", &count)
            .finish()
    }
}

impl CredentialStore for InMemoryCredentialStore {
    fn get(&self, service: &str, account: &str) -> Result<Option<String>, String> {
        let guard = self.entries.lock().map_err(|_| "lock poisoned".to_string())?;
        Ok(guard
            .get(&(service.to_string(), account.to_string()))
            .cloned())
    }

    fn set(&self, service: &str, account: &str, secret: &str) -> Result<(), String> {
        if self.fail_writes.lock().map(|g| *g).unwrap_or(false) {
            return Err("simulated keychain write failure".to_string());
        }
        let mut guard = self.entries.lock().map_err(|_| "lock poisoned".to_string())?;
        guard.insert((service.to_string(), account.to_string()), secret.to_string());
        Ok(())
    }

    fn delete(&self, service: &str, account: &str) -> Result<(), String> {
        let mut guard = self.entries.lock().map_err(|_| "lock poisoned".to_string())?;
        guard.remove(&(service.to_string(), account.to_string()));
        Ok(())
    }
}
