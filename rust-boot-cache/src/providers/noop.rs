//! `cache.type = none`: caching disabled, manager still injectable
//! (Spring's `NoOpCacheManager`, ADR-0028 §3).

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;

use crate::cache::{Cache, CacheManager};
use crate::error::CacheError;

/// A cache that stores nothing and never fails.
pub struct NoOpCache {
    name: String,
}

impl NoOpCache {
    /// Named no-op cache.
    #[must_use]
    pub fn new(name: &str) -> Self {
        Self {
            name: name.to_string(),
        }
    }
}

#[async_trait]
impl Cache for NoOpCache {
    fn name(&self) -> &str {
        &self.name
    }

    async fn get(&self, _key: &str) -> Result<Option<Vec<u8>>, CacheError> {
        Ok(None)
    }

    async fn put(
        &self,
        _key: &str,
        _value: Vec<u8>,
        _ttl: Option<Duration>,
    ) -> Result<(), CacheError> {
        Ok(())
    }

    async fn evict(&self, _key: &str) -> Result<bool, CacheError> {
        Ok(false)
    }

    async fn clear(&self) -> Result<(), CacheError> {
        Ok(())
    }
}

/// The `cache.type = none` manager.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoOpCacheManager;

#[async_trait]
impl CacheManager for NoOpCacheManager {
    fn cache_names(&self) -> Vec<String> {
        Vec::new()
    }

    fn cache(&self, name: &str) -> Arc<dyn Cache> {
        Arc::new(NoOpCache::new(name))
    }
}
