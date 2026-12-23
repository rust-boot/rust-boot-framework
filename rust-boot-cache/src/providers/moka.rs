//! The Moka in-memory provider (`moka` feature, ADR-0028 §3, LLD-10 §5.2).
//!
//! Moka is the Rust Caffeine analogue: concurrent, size-bounded, with TTL and
//! time-to-idle. It is a provider, not the framework default, so the default
//! build carries no third-party cache dependency.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;

use crate::cache::Cache;
use crate::error::CacheError;
use crate::manager::CacheFactory;

/// Creates [`MokaCache`] instances from one configuration.
#[derive(Debug, Clone)]
pub struct MokaCacheFactory {
    max_capacity: u64,
    ttl: Option<Duration>,
    tti: Option<Duration>,
}

impl MokaCacheFactory {
    /// `max_capacity` bounds entries per cache; `ttl`/`tti` are optional.
    #[must_use]
    pub fn new(max_capacity: u64, ttl: Option<Duration>, tti: Option<Duration>) -> Self {
        Self {
            max_capacity,
            ttl,
            tti,
        }
    }
}

impl CacheFactory for MokaCacheFactory {
    fn create(&self, name: &str) -> Arc<dyn Cache> {
        let mut builder = moka::future::Cache::builder().max_capacity(self.max_capacity);
        if let Some(ttl) = self.ttl {
            builder = builder.time_to_live(ttl);
        }
        if let Some(tti) = self.tti {
            builder = builder.time_to_idle(tti);
        }
        Arc::new(MokaCache {
            name: name.to_string(),
            default_ttl: self.ttl,
            inner: builder.build(),
        })
    }
}

/// A named `moka::future::Cache`.
pub struct MokaCache {
    name: String,
    default_ttl: Option<Duration>,
    inner: moka::future::Cache<String, Vec<u8>>,
}

#[async_trait]
impl Cache for MokaCache {
    fn name(&self) -> &str {
        &self.name
    }

    async fn get(&self, key: &str) -> Result<Option<Vec<u8>>, CacheError> {
        Ok(self.inner.get(key).await)
    }

    async fn put(
        &self,
        key: &str,
        value: Vec<u8>,
        ttl: Option<Duration>,
    ) -> Result<(), CacheError> {
        // Moka's TTL is a cache-level policy. A per-entry TTL that differs
        // from the configured one is a documented v1 limitation, not silent.
        if ttl.is_some() && ttl != self.default_ttl {
            tracing::debug!(
                target: "rust_boot::cache",
                cache = self.name,
                "moka uses its cache-level TTL; per-entry TTL ignored"
            );
        }
        self.inner.insert(key.to_string(), value).await;
        Ok(())
    }

    async fn evict(&self, key: &str) -> Result<bool, CacheError> {
        Ok(self.inner.remove(key).await.is_some())
    }

    async fn clear(&self) -> Result<(), CacheError> {
        self.inner.invalidate_all();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn round_trip_and_clear() {
        let factory = MokaCacheFactory::new(100, Some(Duration::from_secs(60)), None);
        let c = factory.create("users");
        c.put("42", b"u".to_vec(), None).await.unwrap();
        assert_eq!(c.get("42").await.unwrap(), Some(b"u".to_vec()));
        assert!(c.evict("42").await.unwrap());
        assert!(!c.evict("42").await.unwrap());
        c.put("1", b"a".to_vec(), None).await.unwrap();
        c.clear().await.unwrap();
        assert_eq!(c.get("1").await.unwrap(), None);
    }
}
