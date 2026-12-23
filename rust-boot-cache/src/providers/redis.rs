//! The Redis provider (`redis` feature, ADR-0028 §3, LLD-10 §5.3).
//!
//! The client is constructed synchronously; the connection is opened lazily on
//! first use and reconnects through `redis::aio::ConnectionManager`. That keeps
//! auto-configuration within its sync contract and lets the application start
//! while the cache server is down.

use std::str::FromStr;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use redis::aio::ConnectionManager;
use redis::{Client, ConnectionInfo};
use secrecy::ExposeSecret;

use crate::cache::Cache;
use crate::config::RedisCacheConfig;
use crate::error::CacheError;
use crate::manager::CacheFactory;

/// Shared Redis client + lazily established connection for all caches.
pub struct RedisBackend {
    client: Client,
    connection: tokio::sync::OnceCell<ConnectionManager>,
}

impl RedisBackend {
    /// Parse the URL/credentials and build a client (no I/O).
    pub fn new(cfg: &RedisCacheConfig) -> Result<Self, CacheError> {
        let mut info = ConnectionInfo::from_str(&cfg.url)
            .map_err(|e| CacheError::config("redis", format!("invalid url: {e}")))?;
        let mut settings = info.redis_settings().clone();
        if let Some(username) = &cfg.username {
            settings = settings.set_username(username);
        }
        if let Some(password) = &cfg.password {
            settings = settings.set_password(password.expose_secret());
        }
        info = info.set_redis_settings(settings);
        let client = Client::open(info)
            .map_err(|e| CacheError::config("redis", format!("cannot build client: {e}")))?;
        Ok(Self {
            client,
            connection: tokio::sync::OnceCell::new(),
        })
    }

    /// The shared connection, connecting on first use.
    ///
    /// A failed attempt leaves the cell empty, so the next operation retries
    /// instead of pinning the failure forever.
    pub async fn connection(&self) -> Result<ConnectionManager, CacheError> {
        self.connection
            .get_or_try_init(|| async {
                self.client
                    .get_connection_manager()
                    .await
                    .map_err(|e| CacheError::backend("redis", e))
            })
            .await
            .cloned()
    }

    /// Connect and `PING` (the `warm_up` fail-fast hook).
    pub async fn ping(&self) -> Result<(), CacheError> {
        let mut conn = self.connection().await?;
        redis::cmd("PING")
            .query_async::<String>(&mut conn)
            .await
            .map_err(|e| CacheError::backend("redis", e))?;
        Ok(())
    }
}

/// Creates namespaced [`RedisCache`] instances over one backend.
#[derive(Clone)]
pub struct RedisCacheFactory {
    backend: Arc<RedisBackend>,
    prefix: String,
    default_ttl: Option<Duration>,
}

impl RedisCacheFactory {
    /// Build from `cache.redis.*`; `global_ttl` is `cache.default-ttl-secs`.
    pub fn new(cfg: &RedisCacheConfig, global_ttl: Option<Duration>) -> Result<Self, CacheError> {
        Ok(Self {
            backend: Arc::new(RedisBackend::new(cfg)?),
            prefix: cfg.prefix.clone(),
            default_ttl: cfg.ttl_secs.map(Duration::from_secs).or(global_ttl),
        })
    }
}

#[async_trait]
impl CacheFactory for RedisCacheFactory {
    fn create(&self, name: &str) -> Arc<dyn Cache> {
        Arc::new(RedisCache {
            name: name.to_string(),
            backend: Arc::clone(&self.backend),
            prefix: self.prefix.clone(),
            default_ttl: self.default_ttl,
        })
    }

    async fn warm_up(&self) -> Result<(), CacheError> {
        self.backend.ping().await
    }
}

/// One namespaced view over the shared Redis connection.
pub struct RedisCache {
    name: String,
    backend: Arc<RedisBackend>,
    prefix: String,
    default_ttl: Option<Duration>,
}

impl RedisCache {
    /// Full key: `<prefix>:<cache-name>:<key>`.
    #[must_use]
    pub fn cache_key(&self, key: &str) -> String {
        format!("{}:{}:{}", self.prefix, self.name, key)
    }

    fn pattern(&self) -> String {
        format!("{}:{}:*", self.prefix, self.name)
    }
}

#[async_trait]
impl Cache for RedisCache {
    fn name(&self) -> &str {
        &self.name
    }

    async fn get(&self, key: &str) -> Result<Option<Vec<u8>>, CacheError> {
        let mut conn = self.backend.connection().await?;
        redis::cmd("GET")
            .arg(self.cache_key(key))
            .query_async::<Option<Vec<u8>>>(&mut conn)
            .await
            .map_err(|e| CacheError::backend(&self.name, e))
    }

    async fn put(
        &self,
        key: &str,
        value: Vec<u8>,
        ttl: Option<Duration>,
    ) -> Result<(), CacheError> {
        let mut conn = self.backend.connection().await?;
        let mut cmd = redis::cmd("SET");
        cmd.arg(self.cache_key(key)).arg(value);
        if let Some(ttl) = ttl.or(self.default_ttl) {
            cmd.arg("PX").arg((ttl.as_millis() as u64).max(1));
        }
        cmd.query_async::<()>(&mut conn)
            .await
            .map_err(|e| CacheError::backend(&self.name, e))
    }

    async fn evict(&self, key: &str) -> Result<bool, CacheError> {
        let mut conn = self.backend.connection().await?;
        let removed: i64 = redis::cmd("DEL")
            .arg(self.cache_key(key))
            .query_async(&mut conn)
            .await
            .map_err(|e| CacheError::backend(&self.name, e))?;
        Ok(removed > 0)
    }

    async fn clear(&self) -> Result<(), CacheError> {
        let mut conn = self.backend.connection().await?;
        let pattern = self.pattern();
        let mut cursor: u64 = 0;
        loop {
            let (next, keys): (u64, Vec<String>) = redis::cmd("SCAN")
                .arg(cursor)
                .arg("MATCH")
                .arg(&pattern)
                .arg("COUNT")
                .arg(256)
                .query_async(&mut conn)
                .await
                .map_err(|e| CacheError::backend(&self.name, e))?;
            if !keys.is_empty() {
                redis::cmd("DEL")
                    .arg(&keys)
                    .query_async::<i64>(&mut conn)
                    .await
                    .map_err(|e| CacheError::backend(&self.name, e))?;
            }
            cursor = next;
            if cursor == 0 {
                break;
            }
        }
        Ok(())
    }

    async fn contains(&self, key: &str) -> Result<bool, CacheError> {
        let mut conn = self.backend.connection().await?;
        let exists: i64 = redis::cmd("EXISTS")
            .arg(self.cache_key(key))
            .query_async(&mut conn)
            .await
            .map_err(|e| CacheError::backend(&self.name, e))?;
        Ok(exists > 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cache() -> RedisCache {
        RedisCache {
            name: "users".into(),
            backend: Arc::new(RedisBackend {
                client: Client::open("redis://127.0.0.1:6379").unwrap(),
                connection: tokio::sync::OnceCell::new(),
            }),
            prefix: "rb".into(),
            default_ttl: None,
        }
    }

    #[test]
    fn keys_are_namespaced_per_cache() {
        let c = cache();
        assert_eq!(c.cache_key("42"), "rb:users:42");
        assert_eq!(c.pattern(), "rb:users:*");
    }

    #[test]
    fn bad_url_is_a_config_error() {
        let cfg = RedisCacheConfig {
            url: "not a url".into(),
            ..RedisCacheConfig::default()
        };
        assert!(matches!(
            RedisBackend::new(&cfg),
            Err(CacheError::Config { .. })
        ));
    }
}
