//! The `cache.*` configuration tree (ADR-0028 §5, LLD-10 §3).

use std::time::Duration;

use secrecy::SecretString;
use serde::Deserialize;

/// Which provider the auto-configuration registers.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CacheProvider {
    /// Dependency-free in-memory provider (the default).
    #[default]
    Simple,
    /// Moka in-memory provider (`moka` feature).
    Moka,
    /// Redis provider (`redis` feature).
    Redis,
    /// Valkey provider (`valkey` feature).
    Valkey,
    /// Caching disabled, but a `CacheManager` stays injectable.
    None,
}

impl CacheProvider {
    /// The value spelled in `cache.type`.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Simple => "simple",
            Self::Moka => "moka",
            Self::Redis => "redis",
            Self::Valkey => "valkey",
            Self::None => "none",
        }
    }
}

/// `cache.*` (Spring's `spring.cache.*` analogue).
///
/// A `#[config]` component: once `rust-boot-cache` is linked,
/// `Arc<CacheConfig>` is injectable like any other config struct. An absent
/// section binds all defaults (`simple` provider).
#[rust_boot_core::config(prefix = "cache", strict)]
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct CacheConfig {
    /// Provider selection. YAML key: `type` (`provider` also binds).
    #[serde(rename = "type", alias = "provider")]
    pub provider: CacheProvider,
    /// Cache names created eagerly during `warm_up`; any other name is
    /// created on demand by [`crate::CacheManager::cache`].
    pub cache_names: Vec<String>,
    /// TTL used when a provider has no more specific TTL configured.
    pub default_ttl_secs: Option<u64>,
    /// `cache.simple.*`.
    pub simple: SimpleCacheConfig,
    /// `cache.moka.*`.
    pub moka: MokaCacheConfig,
    /// `cache.redis.*`.
    pub redis: RedisCacheConfig,
    /// `cache.valkey.*`.
    pub valkey: ValkeyCacheConfig,
}

impl CacheConfig {
    /// `default-ttl-secs` as a duration.
    #[must_use]
    pub fn default_ttl(&self) -> Option<Duration> {
        self.default_ttl_secs.map(Duration::from_secs)
    }
}

/// `cache.simple.*` (the default provider).
#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct SimpleCacheConfig {
    /// Maximum entries per cache; expired entries go first, then arbitrary
    /// ones (no LRU — use `moka` when eviction policy matters).
    #[serde(alias = "max-entries")]
    pub max_entries: usize,
    /// Default TTL; `None` means entries live until evicted.
    #[serde(alias = "ttl-secs")]
    pub ttl_secs: Option<u64>,
}

impl Default for SimpleCacheConfig {
    fn default() -> Self {
        Self {
            max_entries: 10_000,
            ttl_secs: None,
        }
    }
}

/// `cache.moka.*`.
#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct MokaCacheConfig {
    /// Entry capacity per cache (Moka's weighted size is entries here).
    #[serde(alias = "max-capacity")]
    pub max_capacity: u64,
    /// Time-to-live.
    #[serde(alias = "ttl-secs")]
    pub ttl_secs: Option<u64>,
    /// Time-to-idle.
    #[serde(alias = "tti-secs")]
    pub tti_secs: Option<u64>,
}

impl Default for MokaCacheConfig {
    fn default() -> Self {
        Self {
            max_capacity: 10_000,
            ttl_secs: None,
            tti_secs: None,
        }
    }
}

/// `cache.redis.*`.
#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct RedisCacheConfig {
    /// Connection URL (`redis://`, `rediss://` for TLS-capable drivers).
    pub url: String,
    /// ACL username, if any.
    pub username: Option<String>,
    /// Password; redacted from `Debug`/logs by `SecretString`.
    pub password: Option<SecretString>,
    /// Key namespace: keys are `<prefix>:<cache-name>:<key>`.
    pub prefix: String,
    /// Default TTL.
    #[serde(alias = "ttl-secs")]
    pub ttl_secs: Option<u64>,
}

impl Default for RedisCacheConfig {
    fn default() -> Self {
        Self {
            url: "redis://127.0.0.1:6379".into(),
            username: None,
            password: None,
            prefix: "rb".into(),
            ttl_secs: None,
        }
    }
}

/// `cache.valkey.*`.
#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct ValkeyCacheConfig {
    /// Connection URL (`valkey://` or `redis://`).
    pub url: String,
    /// Key namespace: keys are `<prefix>:<cache-name>:<key>`.
    pub prefix: String,
    /// Default TTL.
    #[serde(alias = "ttl-secs")]
    pub ttl_secs: Option<u64>,
}

impl Default for ValkeyCacheConfig {
    fn default() -> Self {
        Self {
            url: "valkey://127.0.0.1:6379".into(),
            prefix: "rb".into(),
            ttl_secs: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_boot_core::Config;

    fn cfg(toml: &str) -> CacheConfig {
        let config = Config::builder()
            .no_process_env()
            .no_process_args()
            .toml_str(toml)
            .build()
            .unwrap();
        config.extract_prefix::<CacheConfig>("cache").unwrap()
    }

    #[test]
    fn absent_section_binds_defaults() {
        let c = cfg("");
        assert_eq!(c.provider, CacheProvider::Simple);
        assert_eq!(c.simple.max_entries, 10_000);
        assert!(c.cache_names.is_empty());
    }

    #[test]
    fn type_selects_provider_and_kebab_keys_bind() {
        let c = cfg("[cache]\ntype = \"moka\"\ncache-names = [\"users\", \"orders\"]\ndefault-ttl-secs = 30\n[cache.moka]\nmax-capacity = 42");
        assert_eq!(c.provider, CacheProvider::Moka);
        assert_eq!(c.cache_names, vec!["users", "orders"]);
        assert_eq!(c.default_ttl(), Some(Duration::from_secs(30)));
        assert_eq!(c.moka.max_capacity, 42);
    }

    #[test]
    fn unknown_type_is_a_config_error() {
        let config = Config::builder()
            .no_process_env()
            .no_process_args()
            .toml_str("[cache]\ntype = \"bogus\"")
            .build()
            .unwrap();
        assert!(config.extract_prefix::<CacheConfig>("cache").is_err());
    }

    #[test]
    fn strict_rejects_typos() {
        let config = Config::builder()
            .no_process_env()
            .no_process_args()
            .toml_str("[cache]\nttl-sec = 5")
            .build()
            .unwrap();
        assert!(config.extract_prefix::<CacheConfig>("cache").is_err());
    }
}
