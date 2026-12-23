//! The dependency-free in-memory provider (ADR-0028 §3, LLD-10 §5.1).
//!
//! Functional, not fancy: lazy TTL expiry and a hard entry bound with
//! arbitrary eviction. Use the `moka` provider when admission/eviction policy
//! matters.

use std::collections::HashMap;
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use async_trait::async_trait;

use crate::cache::Cache;
use crate::error::CacheError;
use crate::manager::CacheFactory;

struct Entry {
    value: Vec<u8>,
    expires_at: Option<Instant>,
}

impl Entry {
    fn expired(&self, now: Instant) -> bool {
        self.expires_at.is_some_and(|at| at <= now)
    }
}

/// Creates [`SimpleCache`] instances sharing one configuration.
#[derive(Debug, Clone)]
pub struct SimpleCacheFactory {
    max_entries: usize,
    default_ttl: Option<Duration>,
}

impl SimpleCacheFactory {
    /// `max_entries = 0` means unbounded.
    #[must_use]
    pub fn new(max_entries: usize, default_ttl: Option<Duration>) -> Self {
        Self {
            max_entries,
            default_ttl,
        }
    }
}

impl CacheFactory for SimpleCacheFactory {
    fn create(&self, name: &str) -> Arc<dyn Cache> {
        Arc::new(SimpleCache::new(name, self.max_entries, self.default_ttl))
    }
}

/// A bounded `RwLock<HashMap>` with lazy per-entry TTL.
pub struct SimpleCache {
    name: String,
    max_entries: usize,
    default_ttl: Option<Duration>,
    entries: RwLock<HashMap<String, Entry>>,
}

impl SimpleCache {
    /// `max_entries = 0` means unbounded.
    #[must_use]
    pub fn new(name: &str, max_entries: usize, default_ttl: Option<Duration>) -> Self {
        Self {
            name: name.to_string(),
            max_entries,
            default_ttl,
            entries: RwLock::new(HashMap::new()),
        }
    }

    fn lock(&self) -> std::sync::RwLockWriteGuard<'_, HashMap<String, Entry>> {
        self.entries.write().expect("simple cache lock poisoned")
    }

    /// Drop expired entries, then arbitrary ones until within the bound.
    fn enforce_bound(entries: &mut HashMap<String, Entry>, max_entries: usize) {
        if max_entries == 0 || entries.len() <= max_entries {
            return;
        }
        let now = Instant::now();
        entries.retain(|_, e| !e.expired(now));
        while entries.len() > max_entries {
            let Some(key) = entries.keys().next().cloned() else {
                break;
            };
            entries.remove(&key);
        }
    }
}

#[async_trait]
impl Cache for SimpleCache {
    fn name(&self) -> &str {
        &self.name
    }

    async fn get(&self, key: &str) -> Result<Option<Vec<u8>>, CacheError> {
        let now = Instant::now();
        {
            let entries = self.entries.read().expect("simple cache lock poisoned");
            match entries.get(key) {
                Some(entry) if entry.expired(now) => {}
                Some(entry) => return Ok(Some(entry.value.clone())),
                None => return Ok(None),
            }
        }
        // Expired: take the write lock and remove it.
        let mut entries = self.lock();
        if entries.get(key).is_some_and(|e| e.expired(now)) {
            entries.remove(key);
        }
        Ok(None)
    }

    async fn put(
        &self,
        key: &str,
        value: Vec<u8>,
        ttl: Option<Duration>,
    ) -> Result<(), CacheError> {
        let expires_at = ttl.or(self.default_ttl).map(|ttl| Instant::now() + ttl);
        let mut entries = self.lock();
        entries.insert(key.to_string(), Entry { value, expires_at });
        Self::enforce_bound(&mut entries, self.max_entries);
        Ok(())
    }

    async fn evict(&self, key: &str) -> Result<bool, CacheError> {
        Ok(self.lock().remove(key).is_some())
    }

    async fn clear(&self) -> Result<(), CacheError> {
        self.lock().clear();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cache(max_entries: usize, ttl: Option<Duration>) -> SimpleCache {
        SimpleCache::new("test", max_entries, ttl)
    }

    #[tokio::test]
    async fn put_get_evict_clear() {
        let c = cache(8, None);
        c.put("k", b"v".to_vec(), None).await.unwrap();
        assert_eq!(c.get("k").await.unwrap(), Some(b"v".to_vec()));
        assert!(c.contains("k").await.unwrap());
        assert!(c.evict("k").await.unwrap());
        assert!(!c.evict("k").await.unwrap());
        c.put("k", b"v".to_vec(), None).await.unwrap();
        c.clear().await.unwrap();
        assert_eq!(c.get("k").await.unwrap(), None);
    }

    #[tokio::test]
    async fn ttl_expires_lazily() {
        let c = cache(8, None);
        c.put("k", b"v".to_vec(), Some(Duration::from_millis(20)))
            .await
            .unwrap();
        assert!(c.get("k").await.unwrap().is_some());
        tokio::time::sleep(Duration::from_millis(40)).await;
        assert_eq!(c.get("k").await.unwrap(), None);
        // the expired entry was removed, not just hidden
        assert!(c.entries.read().unwrap().get("k").is_none());
    }

    #[tokio::test]
    async fn bound_evicts() {
        let c = cache(2, None);
        for k in ["a", "b", "c"] {
            c.put(k, b"v".to_vec(), None).await.unwrap();
        }
        assert_eq!(c.entries.read().unwrap().len(), 2);
    }

    #[tokio::test]
    async fn default_ttl_applies_when_put_has_none() {
        let c = cache(8, Some(Duration::from_millis(20)));
        c.put("k", b"v".to_vec(), None).await.unwrap();
        tokio::time::sleep(Duration::from_millis(40)).await;
        assert_eq!(c.get("k").await.unwrap(), None);
    }
}
