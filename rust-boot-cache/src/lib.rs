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

#[cfg(feature = "moka")]
pub use providers::{MokaCache, MokaCacheFactory};
#[cfg(feature = "redis")]
pub use providers::{RedisCache, RedisCacheFactory};
#[cfg(feature = "simple")]
pub use providers::{SimpleCache, SimpleCacheFactory};
#[cfg(feature = "valkey")]
pub use providers::{ValkeyCache, ValkeyCacheFactory};
