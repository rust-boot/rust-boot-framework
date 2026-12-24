//! Deterministic in-memory [`SecretManager`] for tests and local experiments
//! (LLD-11 §2.6).

use std::collections::HashMap;
use std::sync::RwLock;

use async_trait::async_trait;
use rust_boot_core::SecretString;

use crate::error::SecretError;
use crate::manager::SecretManager;
use crate::secret::SecretRef;

/// A tiny [`SecretManager`] backed by an in-memory map.
///
/// Intended for `TestApp::replace_dyn` or unit tests: no I/O, no background
/// refresh, no provider features. `get` returns a cloned `SecretString`
/// snapshot (redacted and zeroizing).
#[derive(Debug, Default)]
pub struct InMemorySecretManager {
    secrets: RwLock<HashMap<SecretRef, SecretString>>,
}

impl InMemorySecretManager {
    /// An empty manager.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Build from `(SecretRef, SecretString)` pairs.
    #[must_use]
    pub fn with_secrets<I>(secrets: I) -> Self
    where
        I: IntoIterator<Item = (SecretRef, SecretString)>,
    {
        Self {
            secrets: RwLock::new(secrets.into_iter().collect()),
        }
    }

    /// Insert or replace a secret value.
    pub fn insert(&self, secret_ref: SecretRef, value: SecretString) {
        self.secrets
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert(secret_ref, value);
    }
}

#[async_trait]
impl SecretManager for InMemorySecretManager {
    async fn get(&self, secret_ref: &SecretRef) -> Result<Option<SecretString>, SecretError> {
        Ok(self
            .secrets
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(secret_ref)
            .cloned())
    }

    async fn refresh(&self) -> Result<(), SecretError> {
        Ok(())
    }

    fn registered_refs(&self) -> Vec<SecretRef> {
        self.secrets
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .keys()
            .cloned()
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn secret(value: &str) -> SecretString {
        SecretString::new(value.to_string().into_boxed_str())
    }

    #[tokio::test]
    async fn gets_and_requires_in_memory_values() {
        let manager = InMemorySecretManager::with_secrets([(
            SecretRef::new("db/password"),
            secret("s3cret"),
        )]);
        let value = manager
            .require(&SecretRef::new("db/password"))
            .await
            .unwrap();
        assert_eq!(value.expose_secret(), "s3cret");
        assert!(manager
            .get(&SecretRef::new("missing"))
            .await
            .unwrap()
            .is_none());
        assert!(matches!(
            manager.require(&SecretRef::new("missing")).await,
            Err(SecretError::NotFound { .. })
        ));
        assert_eq!(manager.registered_refs().len(), 1);
    }

    use rust_boot_core::ExposeSecret;
}
