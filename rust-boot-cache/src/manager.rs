//! The provider-agnostic cache manager and the backend factory seam
//! (ADR-0028 §4, LLD-10 §4).

use std::collections::BTreeMap;
use std::sync::{Arc, RwLock};

use async_trait::async_trait;

use crate::cache::{Cache, CacheManager};
use crate::error::CacheError;

/// How a provider creates one cache instance.
///
/// The manager owns the name → instance map; the provider only knows how to
/// build a cache for a name. `warm_up`/`close` are the optional eager hooks
/// (remote connections); in-memory providers keep the defaults.
#[async_trait]
pub trait CacheFactory: Send + Sync {
    /// Build the cache for `name`.
    fn create(&self, name: &str) -> Arc<dyn Cache>;

    /// Establish shared resources (a Redis connection, a Valkey client).
    /// Called by [`CacheManager::warm_up`].
    async fn warm_up(&self) -> Result<(), CacheError> {
        Ok(())
    }

    /// Release shared resources.
    async fn close(&self) {}
}

/// The one [`CacheManager`] every provider plugs into.
///
/// Cache instances are created lazily and memoized by name: two calls to
/// [`CacheManager::cache`] with the same name return the same `Arc`, so
/// provider-side state (Moka's admission policy, the simple map) is not
/// duplicated. `cache-names` entries are pre-created.
pub struct DefaultCacheManager {
    factory: Arc<dyn CacheFactory>,
    caches: RwLock<BTreeMap<String, Arc<dyn Cache>>>,
    eager_names: Vec<String>,
}

impl DefaultCacheManager {
    /// Build a manager over `factory`, pre-creating `cache_names`.
    #[must_use]
    pub fn new(factory: Arc<dyn CacheFactory>, cache_names: Vec<String>) -> Self {
        let mut caches = BTreeMap::new();
        for name in &cache_names {
            caches.insert(name.clone(), factory.create(name));
        }
        Self {
            factory,
            caches: RwLock::new(caches),
            eager_names: cache_names,
        }
    }
}

#[async_trait]
impl CacheManager for DefaultCacheManager {
    fn cache_names(&self) -> Vec<String> {
        self.caches
            .read()
            .expect("cache manager lock poisoned")
            .keys()
            .cloned()
            .collect()
    }

    fn cache(&self, name: &str) -> Arc<dyn Cache> {
        if let Some(cache) = self
            .caches
            .read()
            .expect("cache manager lock poisoned")
            .get(name)
        {
            return Arc::clone(cache);
        }
        let mut caches = self.caches.write().expect("cache manager lock poisoned");
        if let Some(cache) = caches.get(name) {
            return Arc::clone(cache);
        }
        let cache = self.factory.create(name);
        caches.insert(name.to_string(), Arc::clone(&cache));
        cache
    }

    async fn warm_up(&self) -> Result<(), CacheError> {
        for name in &self.eager_names {
            let _ = self.cache(name);
        }
        self.factory.warm_up().await
    }

    async fn close(&self) {
        self.factory.close().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::NoOpCache;

    struct CountingFactory;
    impl CacheFactory for CountingFactory {
        fn create(&self, name: &str) -> Arc<dyn Cache> {
            Arc::new(NoOpCache::new(name))
        }
    }

    #[test]
    fn cache_is_memoized_by_name() {
        let m = DefaultCacheManager::new(Arc::new(CountingFactory), vec!["users".into()]);
        let a = m.cache("users");
        let b = m.cache("users");
        assert!(Arc::ptr_eq(&a, &b));
        assert_eq!(m.cache_names(), vec!["users"]);
        let _ = m.cache("orders");
        assert_eq!(m.cache_names(), vec!["orders", "users"]);
    }
}
