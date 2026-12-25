//! Health model: status types, the [`HealthIndicator`] contract, and the
//! `HEALTH_INDICATORS` linkme slice (LLD-05 §2, ADR-0006 §6, ADR-0007/0008).
//!
//! Health is protocol-agnostic, so it lives in core: `rust-boot-actuator`
//! exposes it over HTTP, but background jobs or gRPC health services could
//! run the same checks without axum. Introspection discipline (ADR-0008):
//! consumers read descriptors, never downcast instances.
//!
//! The `check` function takes `&AppContext` — indicators inspect the built
//! graph (a pool component, typically). This replaces LLD-05's earlier
//! `build: fn() -> Arc<dyn HealthIndicator>` sketch, which had no honest
//! way to hand the indicator its dependencies without a second DI path.

use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;

use linkme::distributed_slice;
use serde::Serialize;

use crate::registry::AppContext;

/// Health box type ("UP"/"DOWN" in JSON, Spring-actuator-shaped).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum HealthStatus {
    Up,
    Unknown,
    Down,
    OutOfService,
}

impl HealthStatus {
    /// Aggregation severity: worst wins. `Unknown` ranks **below** `Up` —
    /// one unrecognized probe must not mask healthy components (Spring's
    /// `Status` ordering agrees). Empty documents aggregate to `Unknown`
    /// via [`Health::aggregate`].
    const fn severity(self) -> u8 {
        match self {
            Self::Unknown => 0,
            Self::Up => 1,
            Self::OutOfService => 2,
            Self::Down => 3,
        }
    }
}

/// One component's health result.
#[derive(Clone, Debug, Serialize)]
pub struct ComponentHealth {
    pub status: HealthStatus,
    /// Non-secret detail (latency ms, queue depth …). Never credentials.
    pub details: BTreeMap<String, String>,
}

impl ComponentHealth {
    /// `UP` with no details.
    pub fn up() -> Self {
        Self {
            status: HealthStatus::Up,
            details: BTreeMap::new(),
        }
    }
    /// `DOWN` with no details.
    pub fn down() -> Self {
        Self {
            status: HealthStatus::Down,
            details: BTreeMap::new(),
        }
    }
    /// `UP` carrying details.
    pub fn up_with(details: BTreeMap<String, String>) -> Self {
        Self {
            status: HealthStatus::Up,
            details,
        }
    }
    /// `DOWN` carrying details (e.g. `{"error": "connection refused"}`).
    pub fn down_with(details: BTreeMap<String, String>) -> Self {
        Self {
            status: HealthStatus::Down,
            details,
        }
    }
}

/// The aggregate health document: overall status plus per-component detail.
#[derive(Clone, Debug, Serialize)]
pub struct Health {
    pub status: HealthStatus,
    pub components: BTreeMap<String, ComponentHealth>,
}

impl Health {
    /// Aggregate a set of component results: overall status is the
    /// highest-severity individual status (any `Down` takes the document
    /// down; `Unknown` never masks an `Up`). No indicators ⇒ `Unknown`.
    #[must_use]
    pub fn aggregate(components: BTreeMap<String, ComponentHealth>) -> Self {
        let status = components
            .values()
            .map(|c| c.status)
            .max_by_key(|s| s.severity())
            .unwrap_or(HealthStatus::Unknown);
        Self { status, components }
    }
}

/// Liveness vs readiness (HLD-03 §5.2): a filter, not separate registries.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum HealthGroup {
    Liveness,
    Readiness,
    /// Runs in both groups (a dependency-free check).
    Both,
}

/// Boxed future returned by an indicator check (plain-fn slice entries,
/// ADR-0007 const-constructibility).
pub type HealthCheckFuture<'a> = Pin<Box<dyn Future<Output = ComponentHealth> + Send + 'a>>;

/// One registered health check.
///
/// Implementors run cheap, bounded probes (a `SELECT 1`, an upstream ping)
/// against components fetched from the passed [`AppContext`]
/// (`ctx.get::<T>()`). Nothing here knows about HTTP.
#[async_trait::async_trait]
pub trait HealthIndicator: Send + Sync + 'static {
    /// Component name in the health document (stable, lowercase).
    fn name(&self) -> &'static str;
    /// Which probe group(s) include this indicator.
    fn group(&self) -> HealthGroup {
        HealthGroup::Readiness
    }
    /// Run the probe. Must not panic on an unhealthy dependency — return
    /// `ComponentHealth::down_with` instead.
    async fn check(&self, ctx: &AppContext) -> ComponentHealth;
}

/// Upcast from an erased builder result to the trait object (mirrors
/// `LifecycleUpcast`; keeps the descriptor a plain const-constructible fn
/// pointer bundle).
pub type HealthIndicatorBuild = fn() -> std::sync::Arc<dyn HealthIndicator>;

/// Metadata for one registered health indicator (`linkme` slice entry).
///
/// Registers via a distributed-slice static:
///
/// ```ignore
/// #[::rust_boot_core::__private::linkme::distributed_slice(rust_boot_core::HEALTH_INDICATORS)]
/// #[linkme(crate = ::rust_boot_core::__private::linkme)]
/// static DB_HEALTH: &HealthIndicatorDescriptor =
///     &HealthIndicatorDescriptor::new("db", || std::sync::Arc::new(DbHealth));
/// ```
#[derive(Clone, Copy)]
pub struct HealthIndicatorDescriptor {
    /// Diagnostics + document key (the registered name; the trait's
    /// `name()` is the runtime source, this is the startup-visible copy).
    pub name: &'static str,
    /// Constructs the indicator once per aggregation pass (cheap: indicators
    /// are stateless adapters over context components).
    pub build: HealthIndicatorBuild,
}

impl HealthIndicatorDescriptor {
    /// Const constructor used by registration sites (ADR-0007).
    pub const fn new(name: &'static str, build: HealthIndicatorBuild) -> Self {
        Self { name, build }
    }
}

/// Every registered health indicator (ADR-0007 distributed slice).
#[allow(unsafe_code)]
#[distributed_slice]
pub static HEALTH_INDICATORS: [&'static HealthIndicatorDescriptor];

/// All registered descriptors, sorted by name (deterministic aggregation).
#[must_use]
pub fn health_indicator_descriptors() -> Vec<&'static HealthIndicatorDescriptor> {
    let mut v: Vec<&'static HealthIndicatorDescriptor> =
        HEALTH_INDICATORS.iter().copied().collect();
    v.sort_by(|a, b| a.name.cmp(b.name));
    v
}

/// Run all registered indicators matching `group` (None = all) against
/// `ctx` and aggregate the results (actuator `/health`, non-HTTP callers).
pub async fn aggregate_health(ctx: &AppContext, group: Option<HealthGroup>) -> Health {
    let mut components = BTreeMap::new();
    for d in health_indicator_descriptors() {
        let indicator = (d.build)();
        let in_group = match (group, indicator.group()) {
            (None, _) => true,
            (Some(HealthGroup::Liveness), HealthGroup::Liveness | HealthGroup::Both) => true,
            (Some(HealthGroup::Readiness), HealthGroup::Readiness | HealthGroup::Both) => true,
            (Some(_), _) => false,
        };
        if in_group {
            components.insert(indicator.name().to_owned(), indicator.check(ctx).await);
        }
    }
    Health::aggregate(components)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::AppContext;

    fn ch(status: HealthStatus) -> ComponentHealth {
        ComponentHealth {
            status,
            details: BTreeMap::new(),
        }
    }
    fn doc(pairs: &[(&str, HealthStatus)]) -> BTreeMap<String, ComponentHealth> {
        pairs
            .iter()
            .map(|(n, s)| ((*n).to_owned(), ch(*s)))
            .collect()
    }

    #[test]
    fn any_down_takes_the_document_down() {
        let h = Health::aggregate(doc(&[("a", HealthStatus::Up), ("b", HealthStatus::Down)]));
        assert_eq!(h.status, HealthStatus::Down);
    }

    #[test]
    fn unknown_never_masks_up() {
        let h = Health::aggregate(doc(&[
            ("a", HealthStatus::Up),
            ("b", HealthStatus::Unknown),
        ]));
        assert_eq!(h.status, HealthStatus::Up);
        let h = Health::aggregate(doc(&[
            ("a", HealthStatus::Up),
            ("b", HealthStatus::OutOfService),
        ]));
        assert_eq!(h.status, HealthStatus::OutOfService);
    }

    #[test]
    fn empty_aggregate_is_unknown() {
        assert_eq!(
            Health::aggregate(BTreeMap::new()).status,
            HealthStatus::Unknown
        );
    }

    #[test]
    fn serde_shape_is_spring_style() {
        let h = Health::aggregate(doc(&[("db", HealthStatus::Up)]));
        let json = serde_json::to_string(&h).unwrap();
        assert!(json.contains("\"status\":\"UP\""), "{json}");
        assert!(json.contains("\"db\""), "{json}");
    }

    // ---- group filtering (test-binary slice entries) ------------------------

    struct Live;
    #[async_trait::async_trait]
    impl HealthIndicator for Live {
        fn name(&self) -> &'static str {
            "live"
        }
        fn group(&self) -> HealthGroup {
            HealthGroup::Liveness
        }
        async fn check(&self, _ctx: &AppContext) -> ComponentHealth {
            ch(HealthStatus::Up)
        }
    }

    struct Ready;
    #[async_trait::async_trait]
    impl HealthIndicator for Ready {
        fn name(&self) -> &'static str {
            "ready"
        }
        async fn check(&self, _ctx: &AppContext) -> ComponentHealth {
            ch(HealthStatus::Down)
        }
    }

    #[allow(unsafe_code)]
    #[linkme::distributed_slice(HEALTH_INDICATORS)]
    static LIVE: &HealthIndicatorDescriptor =
        &HealthIndicatorDescriptor::new("live", || std::sync::Arc::new(Live));

    #[allow(unsafe_code)]
    #[linkme::distributed_slice(HEALTH_INDICATORS)]
    static READY: &HealthIndicatorDescriptor =
        &HealthIndicatorDescriptor::new("ready", || std::sync::Arc::new(Ready));

    #[tokio::test]
    async fn group_filter_selects_indicators() {
        let ctx = AppContext::builder().build().unwrap();

        let all = aggregate_health(&ctx, None).await;
        assert_eq!(all.components.len(), 2);
        assert_eq!(all.status, HealthStatus::Down, "ready is Down");

        let live = aggregate_health(&ctx, Some(HealthGroup::Liveness)).await;
        assert_eq!(live.components.len(), 1);
        assert!(live.components.contains_key("live"));
        assert_eq!(live.status, HealthStatus::Up);

        let ready = aggregate_health(&ctx, Some(HealthGroup::Readiness)).await;
        assert_eq!(ready.components.len(), 1);
        assert_eq!(ready.status, HealthStatus::Down);
    }

    #[test]
    fn descriptors_sort_by_name() {
        let names: Vec<_> = health_indicator_descriptors()
            .iter()
            .map(|d| d.name)
            .collect();
        assert_eq!(names, vec!["live", "ready"]);
    }
}
