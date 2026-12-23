//! The Valkey provider (`valkey` feature, ADR-0028 §3, LLD-10 §5.4).
//!
//! Uses the official `valkey-glide` client. The client is configured
//! synchronously from the URL and connected lazily, mirroring the Redis
//! provider: auto-configuration stays sync and a cache outage does not stop
//! startup.
//!
//! `valkey-glide` is young (0.x): this module is the only place that names its
//! types, so an API change is a one-file fix.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use glide::config::GlideClientConfiguration;
use glide::{AsyncCommands, GlideClient};

use crate::cache::Cache;
use crate::config::ValkeyCacheConfig;
use crate::error::CacheError;
use crate::manager::CacheFactory;

/// `valkey://`/`valkeys://` → the `redis://`/`rediss://` schemes GLIDE parses.
fn normalize_url(url: &str) -> String {
    if let Some(rest) = url.strip_prefix("valkeys://") {
        format!("rediss://{rest}")
    } else if let Some(rest) = url.strip_prefix("valkey://") {
        format!("redis://{rest}")
    } else {
        url.to_string()
    }
}

/// Shared Valkey client configuration + lazily connected client.
pub struct ValkeyBackend {
    config: GlideClientConfiguration,
    client: tokio::sync::OnceCell<GlideClient>,
}

impl ValkeyBackend {
    /// Parse the URL and build the GLIDE configuration (no I/O).
    pub fn new(cfg: &ValkeyCacheConfig) -> Result<Self, CacheError> {
        let url = normalize_url(&cfg.url);
        let config = GlideClientConfiguration::from_url(&url)
            .map_err(|e| CacheError::config("valkey", format!("invalid url: {e}")))?;
        Ok(Self {
            config,
            client: tokio::sync::OnceCell::new(),
        })
    }

    /// The shared client, connecting on first use.
    ///
    /// A failed attempt leaves the cell empty so the next operation retries.
    pub async fn client(&self) -> Result<GlideClient, CacheError> {
        self.client
            .get_or_try_init(|| async {
                GlideClient::connect(self.config.clone())
                    .await
                    .map_err(|e| CacheError::backend("valkey", e))
            })
            .await
            .cloned()
    }

    /// Connect and `PING` (the `warm_up` fail-fast hook).
    pub async fn ping(&self) -> Result<(), CacheError> {
        let client = self.client().await?;
        let _: String = client
            .ping()
            .await
            .map_err(|e| CacheError::backend("valkey", e))?;
        Ok(())
    }
}

/// Creates namespaced [`ValkeyCache`] instances over one backend.
#[derive(Clone)]
pub struct ValkeyCacheFactory {
    backend: Arc<ValkeyBackend>,
    prefix: String,
    default_ttl: Option<Duration>,
}

impl ValkeyCacheFactory {
    /// Build from `cache.valkey.*`; `global_ttl` is `cache.default-ttl-secs`.
    pub fn new(cfg: &ValkeyCacheConfig, global_ttl: Option<Duration>) -> Result<Self, CacheError> {
        Ok(Self {
            backend: Arc::new(ValkeyBackend::new(cfg)?),
            prefix: cfg.prefix.clone(),
            default_ttl: cfg.ttl_secs.map(Duration::from_secs).or(global_ttl),
        })
    }
}

#[async_trait]
impl CacheFactory for ValkeyCacheFactory {
    fn create(&self, name: &str) -> Arc<dyn Cache> {
        Arc::new(ValkeyCache {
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

/// One namespaced view over the shared Valkey client.
pub struct ValkeyCache {
    name: String,
    backend: Arc<ValkeyBackend>,
    prefix: String,
    default_ttl: Option<Duration>,
}

impl ValkeyCache {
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
impl Cache for ValkeyCache {
    fn name(&self) -> &str {
        &self.name
    }

    async fn get(&self, key: &str) -> Result<Option<Vec<u8>>, CacheError> {
        let client = self.backend.client().await?;
        let value: Option<Vec<u8>> = client
            .get(self.cache_key(key))
            .await
            .map_err(|e| CacheError::backend(&self.name, e))?;
        Ok(value)
    }

    async fn put(
        &self,
        key: &str,
        value: Vec<u8>,
        ttl: Option<Duration>,
    ) -> Result<(), CacheError> {
        let client = self.backend.client().await?;
        let key = self.cache_key(key);
        if let Some(ttl) = ttl.or(self.default_ttl) {
            client
                .pset_ex(key, value, (ttl.as_millis() as u64).max(1))
                .await
                .map_err(|e| CacheError::backend(&self.name, e))
        } else {
            client
                .set(key, value)
                .await
                .map_err(|e| CacheError::backend(&self.name, e))
        }
    }

    async fn evict(&self, key: &str) -> Result<bool, CacheError> {
        let client = self.backend.client().await?;
        let removed: usize = client
            .del(self.cache_key(key))
            .await
            .map_err(|e| CacheError::backend(&self.name, e))?;
        Ok(removed > 0)
    }

    async fn clear(&self) -> Result<(), CacheError> {
        let client = self.backend.client().await?;
        let mut iter = client
            .scan_match::<_, String>(self.pattern())
            .await
            .map_err(|e| CacheError::backend(&self.name, e))?;
        let mut keys = Vec::new();
        while let Some(item) = iter.next_item().await {
            keys.push(item.map_err(|e| CacheError::backend(&self.name, e))?);
        }
        if !keys.is_empty() {
            let _: usize = client
                .del(keys)
                .await
                .map_err(|e| CacheError::backend(&self.name, e))?;
        }
        Ok(())
    }

    async fn contains(&self, key: &str) -> Result<bool, CacheError> {
        let client = self.backend.client().await?;
        let exists: bool = client
            .exists(self.cache_key(key))
            .await
            .map_err(|e| CacheError::backend(&self.name, e))?;
        Ok(exists)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn valkey_scheme_is_normalized_for_glide() {
        assert_eq!(normalize_url("valkey://h:6379"), "redis://h:6379");
        assert_eq!(normalize_url("valkeys://h:6379"), "rediss://h:6379");
        assert_eq!(normalize_url("redis://h:6379"), "redis://h:6379");
    }

    #[test]
    fn keys_are_namespaced_per_cache() {
        let cache = ValkeyCache {
            name: "users".into(),
            backend: Arc::new(
                ValkeyBackend::new(&ValkeyCacheConfig::default()).expect("config parses"),
            ),
            prefix: "rb".into(),
            default_ttl: None,
        };
        assert_eq!(cache.cache_key("42"), "rb:users:42");
        assert_eq!(cache.pattern(), "rb:users:*");
    }
}
