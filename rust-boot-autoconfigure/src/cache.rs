//! Default `CacheManager` registration for the `cache` starter (ADR-0028,
//! LLD-10 §6).
//!
//! Provider *code* is a Cargo feature on `rust-boot-cache`; the *active*
//! provider is `cache.type` at runtime. This module binds the config, builds
//! the selected manager and registers it as `dyn CacheManager` unless the
//! application already registered one (the `@ConditionalOnMissingBean`
//! analogue, ADR-0001/0014).
//!
//! Only sync-constructible work happens here. Redis and Valkey create their
//! client configuration synchronously and connect lazily on first use, so a
//! cache outage never blocks startup; `CacheManager::warm_up` is the opt-in
//! fail-fast hook.

use std::sync::Arc;
use std::time::Duration;

use rust_boot_cache::{
    CacheConfig, CacheManager, CacheProvider, DefaultCacheManager, NoOpCacheManager,
    SimpleCacheFactory,
};
use rust_boot_core::{
    condition, AutoConfigureModuleDescriptor, Config, ContextBuilder, ContextError,
};

/// Bind `cache.*`; a malformed section aborts startup (ADR-0014).
fn cache_config(config: &Config) -> Result<CacheConfig, ContextError> {
    config
        .extract_prefix::<CacheConfig>("cache")
        .map_err(|e| ContextError::Config {
            reason: format!("cache: {e}"),
        })
}

fn simple_manager(cfg: &CacheConfig) -> Arc<dyn CacheManager + Send + Sync> {
    let ttl = cfg
        .simple
        .ttl_secs
        .map(Duration::from_secs)
        .or_else(|| cfg.default_ttl());
    let factory = SimpleCacheFactory::new(cfg.simple.max_entries, ttl);
    Arc::new(DefaultCacheManager::new(
        Arc::new(factory),
        cfg.cache_names.clone(),
    ))
}

#[cfg(feature = "cache-moka")]
fn moka_manager(cfg: &CacheConfig) -> Result<Arc<dyn CacheManager + Send + Sync>, ContextError> {
    use rust_boot_cache::MokaCacheFactory;
    let ttl = cfg
        .moka
        .ttl_secs
        .map(Duration::from_secs)
        .or_else(|| cfg.default_ttl());
    let tti = cfg.moka.tti_secs.map(Duration::from_secs);
    let factory = MokaCacheFactory::new(cfg.moka.max_capacity, ttl, tti);
    Ok(Arc::new(DefaultCacheManager::new(
        Arc::new(factory),
        cfg.cache_names.clone(),
    )))
}

#[cfg(not(feature = "cache-moka"))]
fn moka_manager(cfg: &CacheConfig) -> Result<Arc<dyn CacheManager + Send + Sync>, ContextError> {
    Err(ContextError::Config {
        reason: format!(
            "cache: provider `{}` requires the `cache-moka` Cargo feature",
            cfg.provider.as_str()
        ),
    })
}

#[cfg(feature = "cache-redis")]
fn redis_manager(cfg: &CacheConfig) -> Result<Arc<dyn CacheManager + Send + Sync>, ContextError> {
    use rust_boot_cache::RedisCacheFactory;
    let factory = RedisCacheFactory::new(&cfg.redis, cfg.default_ttl()).map_err(|e| {
        ContextError::Config {
            reason: format!("cache.redis: {e}"),
        }
    })?;
    Ok(Arc::new(DefaultCacheManager::new(
        Arc::new(factory),
        cfg.cache_names.clone(),
    )))
}

#[cfg(not(feature = "cache-redis"))]
fn redis_manager(cfg: &CacheConfig) -> Result<Arc<dyn CacheManager + Send + Sync>, ContextError> {
    Err(ContextError::Config {
        reason: format!(
            "cache: provider `{}` requires the `cache-redis` Cargo feature",
            cfg.provider.as_str()
        ),
    })
}

#[cfg(feature = "cache-valkey")]
fn valkey_manager(cfg: &CacheConfig) -> Result<Arc<dyn CacheManager + Send + Sync>, ContextError> {
    use rust_boot_cache::ValkeyCacheFactory;
    let factory = ValkeyCacheFactory::new(&cfg.valkey, cfg.default_ttl()).map_err(|e| {
        ContextError::Config {
            reason: format!("cache.valkey: {e}"),
        }
    })?;
    Ok(Arc::new(DefaultCacheManager::new(
        Arc::new(factory),
        cfg.cache_names.clone(),
    )))
}

#[cfg(not(feature = "cache-valkey"))]
fn valkey_manager(cfg: &CacheConfig) -> Result<Arc<dyn CacheManager + Send + Sync>, ContextError> {
    Err(ContextError::Config {
        reason: format!(
            "cache: provider `{}` requires the `cache-valkey` Cargo feature",
            cfg.provider.as_str()
        ),
    })
}

fn register_cache_manager(
    builder: &mut ContextBuilder,
    config: &Config,
) -> Result<(), ContextError> {
    let cfg = cache_config(config)?;
    let manager: Arc<dyn CacheManager + Send + Sync> = match cfg.provider {
        CacheProvider::Simple => simple_manager(&cfg),
        CacheProvider::None => Arc::new(NoOpCacheManager),
        CacheProvider::Moka => moka_manager(&cfg)?,
        CacheProvider::Redis => redis_manager(&cfg)?,
        CacheProvider::Valkey => valkey_manager(&cfg)?,
    };
    builder.add_dyn(manager);
    Ok(())
}

/// Link-time anchor for this module's registration (see
/// `http_client_anchor` for why an unreferenced CGU can be dropped).
pub fn cache_anchor() {}

/// Static registration (ADR-0007), order 150: caches are available to every
/// later module (http-client is 200).
#[allow(unsafe_code)]
#[::rust_boot_core::__private::linkme::distributed_slice(::rust_boot_core::AUTOCONFIGURE_MODULES)]
#[linkme(crate = ::rust_boot_core::__private::linkme)]
static CACHE_MODULE: &AutoConfigureModuleDescriptor = &AutoConfigureModuleDescriptor::new(
    "rust-boot:autoconfigure:cache",
    &[condition::<dyn CacheManager + Send + Sync>()],
    &[],
    &[condition::<dyn CacheManager + Send + Sync>()],
    &["cache"],
    150,
    register_cache_manager,
);

#[cfg(test)]
mod tests {
    use super::*;
    use rust_boot_cache::Cache;
    use rust_boot_core::AppContext;

    fn config(toml: &str) -> Config {
        Config::builder()
            .no_process_env()
            .no_process_args()
            .toml_str(toml)
            .build()
            .unwrap()
    }

    fn manager(ctx: &AppContext) -> Arc<dyn CacheManager + Send + Sync> {
        ctx.get_dyn::<dyn CacheManager + Send + Sync>()
            .expect("cache starter registers a manager")
    }

    #[tokio::test]
    async fn default_registers_the_simple_manager() {
        let ctx = AppContext::builder().config(config("")).build().unwrap();
        let caches = manager(&ctx);
        let users = caches.cache("users");
        users.put("42", b"u".to_vec(), None).await.unwrap();
        assert_eq!(users.get("42").await.unwrap(), Some(b"u".to_vec()));
    }

    #[cfg(feature = "cache-moka")]
    #[tokio::test]
    async fn type_moka_selects_the_moka_manager() {
        let ctx = AppContext::builder()
            .config(config(
                "[cache]\ntype = \"moka\"\n[cache.moka]\nmax-capacity = 8",
            ))
            .build()
            .unwrap();
        let c = manager(&ctx).cache("users");
        c.put("k", b"v".to_vec(), None).await.unwrap();
        assert_eq!(c.get("k").await.unwrap(), Some(b"v".to_vec()));
    }

    #[tokio::test]
    async fn cache_names_are_eager() {
        let ctx = AppContext::builder()
            .config(config("[cache]\ncache-names = [\"users\"]"))
            .build()
            .unwrap();
        assert_eq!(manager(&ctx).cache_names(), vec!["users"]);
    }

    #[tokio::test]
    async fn type_none_registers_a_noop_manager() {
        let ctx = AppContext::builder()
            .config(config("[cache]\ntype = \"none\""))
            .build()
            .unwrap();
        let c = manager(&ctx).cache("anything");
        c.put("k", b"v".to_vec(), None).await.unwrap();
        assert_eq!(c.get("k").await.unwrap(), None);
    }

    struct AppManager;
    #[rust_boot_core::async_trait]
    impl CacheManager for AppManager {
        fn cache_names(&self) -> Vec<String> {
            Vec::new()
        }
        fn cache(&self, _name: &str) -> Arc<dyn Cache> {
            Arc::new(rust_boot_cache::NoOpCache::new("app"))
        }
    }

    #[tokio::test]
    async fn app_registered_manager_backs_the_module_off() {
        let ctx = AppContext::builder()
            .config(config(""))
            .register_dyn::<dyn CacheManager + Send + Sync>(Arc::new(AppManager))
            .build()
            .unwrap();
        assert_eq!(manager(&ctx).cache("users").name(), "app");
    }

    #[cfg(not(feature = "cache-moka"))]
    #[test]
    fn configured_provider_without_its_feature_is_a_startup_error() {
        let err = AppContext::builder()
            .config(config("[cache]\ntype = \"moka\""))
            .build()
            .unwrap_err();
        match err {
            ContextError::Config { reason } => assert!(reason.contains("cache-moka"), "{reason}"),
            other => panic!("expected Config error, got {other:?}"),
        }
    }

    #[test]
    fn unknown_type_is_a_startup_error() {
        let err = AppContext::builder()
            .config(config("[cache]\ntype = \"bogus\""))
            .build()
            .unwrap_err();
        assert!(matches!(err, ContextError::Config { .. }));
    }
}
