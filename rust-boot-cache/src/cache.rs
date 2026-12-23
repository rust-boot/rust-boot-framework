//! The cache boundary: [`Cache`], [`CacheManager`], and the typed [`CacheExt`]
//! helpers (ADR-0028 §2).

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use serde::de::DeserializeOwned;
use serde::Serialize;

use crate::error::CacheError;

/// One named cache.
///
/// Object-safe on purpose: the DI store hands out `Arc<dyn Cache>` and every
/// provider implements the same operations. Values are opaque bytes at this
/// boundary; use [`CacheExt`] for typed access.
#[async_trait]
pub trait Cache: Send + Sync {
    /// The cache name (the namespace, not the provider).
    fn name(&self) -> &str;

    /// Read `key`, or `None` on a miss (including an expired entry).
    async fn get(&self, key: &str) -> Result<Option<Vec<u8>>, CacheError>;

    /// Store `value` under `key`.
    ///
    /// `ttl` overrides the provider's default TTL for this entry where the
    /// provider supports per-entry expiry; `None` means "provider default".
    async fn put(&self, key: &str, value: Vec<u8>, ttl: Option<Duration>)
        -> Result<(), CacheError>;

    /// Remove `key`; `true` if an entry existed.
    async fn evict(&self, key: &str) -> Result<bool, CacheError>;

    /// Remove every entry of **this cache** (never the whole backend).
    async fn clear(&self) -> Result<(), CacheError>;

    /// Whether `key` is present. Default implementation via [`Cache::get`];
    /// providers may override it with a cheaper primitive (`EXISTS`).
    async fn contains(&self, key: &str) -> Result<bool, CacheError> {
        Ok(self.get(key).await?.is_some())
    }
}

/// The cache-manager singleton: Spring's `CacheManager` analogue.
///
/// Registered as `Arc<dyn CacheManager + Send + Sync>` by the starter's
/// auto-configuration (which backs off when the application supplies one).
#[async_trait]
pub trait CacheManager: Send + Sync {
    /// Names that currently exist (eager `cache-names` plus anything created
    /// on demand so far).
    fn cache_names(&self) -> Vec<String>;

    /// Get or create `name`.
    ///
    /// Never fails: providers only fail on I/O, which the returned cache
    /// reports per operation. Two calls with the same name return the same
    /// instance.
    fn cache(&self, name: &str) -> Arc<dyn Cache>;

    /// Eagerly create `cache-names` and establish remote connections.
    ///
    /// Opt-in fail-fast hook: the default implementation does nothing.
    async fn warm_up(&self) -> Result<(), CacheError> {
        Ok(())
    }

    /// Release connections. Called by the application on shutdown.
    async fn close(&self) {}
}

/// Typed conveniences over any [`Cache`], including `dyn Cache`.
///
/// Deliberately not object-safe: these are generic methods on a blanket impl,
/// never the DI key.
#[async_trait]
pub trait CacheExt: Cache {
    /// Deserialize `key` as JSON.
    async fn get_json<T: DeserializeOwned + Send>(
        &self,
        key: &str,
    ) -> Result<Option<T>, CacheError> {
        let Some(bytes) = self.get(key).await? else {
            return Ok(None);
        };
        serde_json::from_slice(&bytes)
            .map(Some)
            .map_err(|e| CacheError::serialization(self.name(), e.to_string()))
    }

    /// Serialize `value` as JSON and store it.
    async fn put_json<T: Serialize + Sync>(
        &self,
        key: &str,
        value: &T,
        ttl: Option<Duration>,
    ) -> Result<(), CacheError> {
        let bytes = serde_json::to_vec(value)
            .map_err(|e| CacheError::serialization(self.name(), e.to_string()))?;
        self.put(key, bytes, ttl).await
    }

    /// Read-through: hit → deserialize; miss → `loader`, then store.
    ///
    /// **Fail-open by contract:** cache read/write errors are logged and the
    /// loader still runs. Only the loader's own error is returned, because a
    /// cache is an optimization, never a correctness boundary.
    async fn get_or_load<T, E, F, Fut>(&self, key: &str, loader: F) -> Result<T, E>
    where
        T: Serialize + DeserializeOwned + Send + Sync + 'static,
        E: Send,
        F: FnOnce() -> Fut + Send,
        Fut: Future<Output = Result<T, E>> + Send,
    {
        match self.get_json::<T>(key).await {
            Ok(Some(value)) => return Ok(value),
            Ok(None) => {}
            Err(err) => tracing::warn!(
                target: "rust_boot::cache",
                cache = self.name(),
                key,
                error = %err,
                "cache read failed; falling through to the loader"
            ),
        }
        let value = loader().await?;
        if let Err(err) = self.put_json(key, &value, None).await {
            tracing::warn!(
                target: "rust_boot::cache",
                cache = self.name(),
                key,
                error = %err,
                "cache write failed; returning the loaded value"
            );
        }
        Ok(value)
    }
}

impl<C: Cache + ?Sized> CacheExt for C {}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::sync::Mutex;

    /// Minimal in-test cache to exercise the extension trait without a
    /// provider; `fail_get` switches it into the failure mode.
    struct TestCache {
        name: String,
        map: Mutex<BTreeMap<String, Vec<u8>>>,
        fail_get: bool,
    }

    impl TestCache {
        fn new(fail_get: bool) -> Self {
            Self {
                name: "test".into(),
                map: Mutex::new(BTreeMap::new()),
                fail_get,
            }
        }
    }

    #[async_trait]
    impl Cache for TestCache {
        fn name(&self) -> &str {
            &self.name
        }
        async fn get(&self, key: &str) -> Result<Option<Vec<u8>>, CacheError> {
            if self.fail_get {
                return Err(CacheError::config(&self.name, "boom"));
            }
            Ok(self.map.lock().unwrap().get(key).cloned())
        }
        async fn put(
            &self,
            key: &str,
            value: Vec<u8>,
            _ttl: Option<Duration>,
        ) -> Result<(), CacheError> {
            self.map.lock().unwrap().insert(key.to_string(), value);
            Ok(())
        }
        async fn evict(&self, key: &str) -> Result<bool, CacheError> {
            Ok(self.map.lock().unwrap().remove(key).is_some())
        }
        async fn clear(&self) -> Result<(), CacheError> {
            self.map.lock().unwrap().clear();
            Ok(())
        }
    }

    #[tokio::test]
    async fn json_round_trip() {
        let c = TestCache::new(false);
        assert_eq!(c.get_json::<Vec<u32>>("k").await.unwrap(), None);
        c.put_json("k", &vec![1u32, 2], None).await.unwrap();
        assert_eq!(c.get_json::<Vec<u32>>("k").await.unwrap(), Some(vec![1, 2]));
    }

    #[tokio::test]
    async fn get_or_load_caches_and_falls_through_on_error() {
        let c = TestCache::new(false);
        let mut loads = 0;
        let first: u32 = c
            .get_or_load("k", || {
                loads += 1;
                async { Ok::<_, CacheError>(7) }
            })
            .await
            .unwrap();
        let second: u32 = c
            .get_or_load("k", || {
                loads += 1;
                async { Ok::<_, CacheError>(9) }
            })
            .await
            .unwrap();
        assert_eq!((first, second, loads), (7, 7, 1));

        // A failing cache must not fail the caller: loader still runs.
        let broken = TestCache::new(true);
        let got: u32 = broken
            .get_or_load("k", || async { Ok::<_, CacheError>(11) })
            .await
            .unwrap();
        assert_eq!(got, 11);
    }
}
