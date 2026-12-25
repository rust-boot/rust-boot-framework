#![deny(unsafe_code)]

//! `rust-boot-cache` — the caching boundary: [`Cache`], [`CacheManager`], and
//! serde helpers ([`CacheExt`]), plus pluggable providers (ADR-0028).
//!
//! The starter is the umbrella `rust-boot-framework` feature `cache`; per
//! ADR-0001 a starter is a feature group, not a separate crate.
//!
//! # Providers
//!
//! | `cache.type` | Cargo feature | Backend |
//! |---|---|---|
//! | `simple` (default) | built in | bounded in-memory map, lazy TTL |
//! | `moka` | `moka` | `moka::future::Cache` |
//! | `redis` | `redis` | `redis` crate (`ConnectionManager`) |
//! | `valkey` | `valkey` | `valkey-glide` |
//! | `none` | built in | [`NoOpCacheManager`] |
//!
//! # Use
//!
//! ```ignore
//! let caches = ctx.get_dyn::<dyn CacheManager + Send + Sync>().expect("cache starter");
//! let users = caches.cache("users");          // created on demand, namespaced
//!
//! let user: User = users
//!     .get_or_load("42", || async { repo.find(42).await })
//!     .await?;                               // cache errors fall through to the loader
//! ```
//!
//! Configuration lives under `cache.*`; [`CacheConfig`] is a `#[config]`
//! component once this crate is linked:
//!
//! ```yaml
//! cache:
//!   type: moka
//!   cache-names: [users]
//!   moka:
//!     max-capacity: 10000
//!     ttl-secs: 300
//! ```

mod cache;
mod config;
mod error;
mod manager;
mod providers;

pub use cache::{Cache, CacheExt, CacheManager};
pub use config::{
    CacheConfig, CacheProvider, MokaCacheConfig, RedisCacheConfig, SimpleCacheConfig,
    ValkeyCacheConfig,
};
pub use error::CacheError;
pub use manager::{CacheFactory, DefaultCacheManager};
pub use providers::{NoOpCache, NoOpCacheManager};

// Declarative caching (ADR-0029): body-rewrite macros, also re-exported by
// the umbrella under the `cache` feature.
pub use rust_boot_macros::{cache_evict, cache_put, cacheable};

#[cfg(feature = "moka")]
pub use providers::{MokaCache, MokaCacheFactory};
#[cfg(feature = "redis")]
pub use providers::{RedisCache, RedisCacheFactory};
#[cfg(feature = "simple")]
pub use providers::{SimpleCache, SimpleCacheFactory};
#[cfg(feature = "valkey")]
pub use providers::{ValkeyCache, ValkeyCacheFactory};

/// Not public API. The expansion target of [`cacheable`], [`cache_put`] and
/// [`cache_evict`]; may change at any time.
///
/// Keeping the serde/tracing work here means an annotated crate needs only a
/// dependency on `rust-boot-cache`, never on `serde_json` or `tracing`
/// directly (the same trick as `rust_boot_core::__private`).
#[doc(hidden)]
pub mod __private {
    use std::time::Duration;

    use serde::de::DeserializeOwned;
    use serde::Serialize;

    use crate::Cache;

    /// Read and deserialize `key`; a miss, an error or a corrupt value all
    /// return `None` (the corrupt entry is evicted and the error logged).
    pub async fn get<T: DeserializeOwned>(cache: &dyn Cache, key: &str) -> Option<T> {
        match cache.get(key).await {
            Ok(Some(bytes)) => match serde_json::from_slice::<T>(&bytes) {
                Ok(value) => Some(value),
                Err(err) => {
                    tracing::warn!(
                        target: "rust_boot::cache",
                        cache = cache.name(),
                        key,
                        error = %err,
                        "cached value does not deserialize; evicting and reloading"
                    );
                    if let Err(err) = cache.evict(key).await {
                        tracing::warn!(
                            target: "rust_boot::cache",
                            cache = cache.name(),
                            key,
                            error = %err,
                            "failed to evict corrupt cache entry"
                        );
                    }
                    None
                }
            },
            Ok(None) => None,
            Err(err) => {
                tracing::warn!(
                    target: "rust_boot::cache",
                    cache = cache.name(),
                    key,
                    error = %err,
                    "cache read failed; running the body"
                );
                None
            }
        }
    }

    /// Serialize and store `value`; failures are logged, never returned.
    pub async fn put<T: Serialize>(cache: &dyn Cache, key: &str, value: &T, ttl: Option<Duration>) {
        match serde_json::to_vec(value) {
            Ok(bytes) => {
                if let Err(err) = cache.put(key, bytes, ttl).await {
                    tracing::warn!(
                        target: "rust_boot::cache",
                        cache = cache.name(),
                        key,
                        error = %err,
                        "cache write failed"
                    );
                }
            }
            Err(err) => tracing::warn!(
                target: "rust_boot::cache",
                cache = cache.name(),
                key,
                error = %err,
                "value does not serialize; nothing cached"
            ),
        }
    }

    /// Evict one key; failures are logged.
    pub async fn evict(cache: &dyn Cache, key: &str) {
        if let Err(err) = cache.evict(key).await {
            tracing::warn!(
                target: "rust_boot::cache",
                cache = cache.name(),
                key,
                error = %err,
                "cache eviction failed"
            );
        }
    }

    /// Clear the whole cache; failures are logged.
    pub async fn clear(cache: &dyn Cache) {
        if let Err(err) = cache.clear().await {
            tracing::warn!(
                target: "rust_boot::cache",
                cache = cache.name(),
                error = %err,
                "cache clear failed"
            );
        }
    }
}
