//! Built-in and feature-gated providers (ADR-0028 §3).

mod noop;

#[cfg(feature = "simple")]
mod simple;

#[cfg(feature = "moka")]
mod moka;

#[cfg(feature = "redis")]
mod redis;

#[cfg(feature = "valkey")]
mod valkey;

pub use noop::{NoOpCache, NoOpCacheManager};

#[cfg(feature = "simple")]
pub use simple::{SimpleCache, SimpleCacheFactory};

#[cfg(feature = "moka")]
pub use moka::{MokaCache, MokaCacheFactory};

#[cfg(feature = "redis")]
pub use redis::{RedisCache, RedisCacheFactory};

#[cfg(feature = "valkey")]
pub use valkey::{ValkeyCache, ValkeyCacheFactory};
