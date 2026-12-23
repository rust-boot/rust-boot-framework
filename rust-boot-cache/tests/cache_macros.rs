//! Integration tests for the declarative cache macros (ADR-0029).

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use rust_boot_cache::{
    cache_evict, cache_put, cacheable, CacheManager, DefaultCacheManager, SimpleCacheFactory,
};

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
struct Item {
    id: i64,
    name: String,
}

fn manager() -> Arc<dyn CacheManager + Send + Sync> {
    Arc::new(DefaultCacheManager::new(
        Arc::new(SimpleCacheFactory::new(100, None)),
        vec!["items".into()],
    ))
}

struct Service {
    caches: Arc<dyn CacheManager + Send + Sync>,
    loads: AtomicUsize,
}

impl Service {
    fn new() -> Self {
        Self {
            caches: manager(),
            loads: AtomicUsize::new(0),
        }
    }

    fn loads(&self) -> usize {
        self.loads.load(Ordering::SeqCst)
    }

    #[cacheable(cache = "items", key = id, manager = self.caches)]
    async fn find(&self, id: i64) -> Result<Item, String> {
        self.loads.fetch_add(1, Ordering::SeqCst);
        Ok(Item {
            id,
            name: format!("item-{id}"),
        })
    }

    #[cacheable(cache = "items", key = id, manager = self.caches)]
    async fn find_failing(&self, id: i64) -> Result<Item, String> {
        self.loads.fetch_add(1, Ordering::SeqCst);
        Err(format!("no item {id}"))
    }

    #[cache_put(cache = "items", key = item.id, manager = self.caches)]
    async fn update(&self, item: Item) -> Result<Item, String> {
        Ok(item)
    }

    #[cache_evict(cache = "items", key = id, manager = self.caches)]
    async fn delete(&self, id: i64) -> Result<(), String> {
        Ok(())
    }

    #[cache_evict(cache = "items", all_entries = true, manager = self.caches)]
    async fn reload(&self) {}

    // Deliberate stacking order: the invalidation is listed first, so its
    // post-body step runs before the put and the fresh value survives.
    #[cache_evict(cache = "items", all_entries = true, manager = self.caches)]
    #[cache_put(cache = "items", key = item.id, manager = self.caches)]
    async fn refresh(&self, item: Item) -> Result<Item, String> {
        Ok(item)
    }
}

#[tokio::test]
async fn cacheable_skips_the_body_on_hit() {
    let s = Service::new();
    let a = s.find(1).await.unwrap();
    let b = s.find(1).await.unwrap();
    assert_eq!(a, b);
    assert_eq!(s.loads(), 1, "second call must hit the cache");
}

#[tokio::test]
async fn different_keys_are_different_entries() {
    let s = Service::new();
    s.find(1).await.unwrap();
    s.find(2).await.unwrap();
    assert_eq!(s.loads(), 2);
}

#[tokio::test]
async fn errors_are_never_cached() {
    let s = Service::new();
    assert!(s.find_failing(1).await.is_err());
    assert!(s.find_failing(1).await.is_err());
    assert_eq!(s.loads(), 2);
}

#[tokio::test]
async fn cache_put_refreshes_the_entry() {
    let s = Service::new();
    s.find(1).await.unwrap();
    s.update(Item {
        id: 1,
        name: "updated".into(),
    })
    .await
    .unwrap();
    assert_eq!(s.find(1).await.unwrap().name, "updated");
    assert_eq!(s.loads(), 1, "find hit the value written by cache_put");
}

#[tokio::test]
async fn cache_evict_by_key_forces_a_reload() {
    let s = Service::new();
    s.find(1).await.unwrap();
    s.delete(1).await.unwrap();
    s.find(1).await.unwrap();
    assert_eq!(s.loads(), 2);
}

#[tokio::test]
async fn cache_evict_all_entries_clears_the_namespace() {
    let s = Service::new();
    s.find(1).await.unwrap();
    s.find(2).await.unwrap();
    s.reload().await;
    s.find(1).await.unwrap();
    s.find(2).await.unwrap();
    assert_eq!(s.loads(), 4, "both entries were cleared");
}

#[tokio::test]
async fn corrupt_entries_are_evicted_and_reloaded() {
    let s = Service::new();
    let cache = s.caches.cache("items");
    cache.put("1", b"not-json".to_vec(), None).await.unwrap();

    let item = s.find(1).await.unwrap();
    assert_eq!(item.name, "item-1");
    assert_eq!(s.loads(), 1);
    // the corrupt entry is gone and the fresh one is cached
    s.find(1).await.unwrap();
    assert_eq!(s.loads(), 1);
}

#[tokio::test]
async fn stacked_evict_then_put_leaves_the_fresh_value() {
    let s = Service::new();
    s.find(1).await.unwrap();
    s.find(2).await.unwrap();
    assert_eq!(s.loads(), 2);

    s.refresh(Item {
        id: 1,
        name: "refreshed".into(),
    })
    .await
    .unwrap();

    assert_eq!(s.find(1).await.unwrap().name, "refreshed");
    assert_eq!(s.loads(), 2);
    // id 2 was cleared by all_entries
    s.find(2).await.unwrap();
    assert_eq!(s.loads(), 3);
}
