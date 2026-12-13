//! Actuator health indicators (increment 10): a real DB readiness probe and a
//! process-only liveness probe, registered into core's `HEALTH_INDICATORS` slice.

use std::collections::BTreeMap;

use rust_boot_core::{
    AppContext, ComponentHealth, HealthGroup, HealthIndicator, HealthIndicatorDescriptor,
};
use sea_orm::{ConnectionTrait, DatabaseConnection, DbBackend, Statement};

/// Readiness probe: `SELECT 1` through the pool component registered by the
/// app. Dependencies must never flip liveness (a pod would be killed for
/// a DB outage), hence `Readiness`, not `Liveness`.
struct DbHealth;

#[rust_boot_core::async_trait]
impl HealthIndicator for DbHealth {
    fn name(&self) -> &'static str {
        "db"
    }
    fn group(&self) -> HealthGroup {
        HealthGroup::Readiness
    }
    async fn check(&self, ctx: &AppContext) -> ComponentHealth {
        let Some(db) = ctx.get::<DatabaseConnection>() else {
            let mut m = BTreeMap::new();
            m.insert("error".into(), "no DatabaseConnection component".into());
            return ComponentHealth::down_with(m);
        };
        let stmt = Statement::from_string(DbBackend::Sqlite, "SELECT 1".to_owned());
        match db.execute_raw(stmt).await {
            Ok(_) => ComponentHealth::up(),
            Err(e) => {
                let mut m = BTreeMap::new();
                // Bounded, and never contains the DSN (sqlite has no
                // credentials in the message; generic discipline anyway).
                m.insert("error".into(), e.to_string().chars().take(120).collect());
                ComponentHealth::down_with(m)
            }
        }
    }
}

/// Liveness probe: process-only — always Up if the handler answers.
struct Alive;

#[rust_boot_core::async_trait]
impl HealthIndicator for Alive {
    fn name(&self) -> &'static str {
        "alive"
    }
    fn group(&self) -> HealthGroup {
        HealthGroup::Liveness
    }
    async fn check(&self, _ctx: &AppContext) -> ComponentHealth {
        ComponentHealth::up()
    }
}

// Slice registration without a direct linkme dependency — the same
// `__private::linkme` redirect ADR-0007's generated code uses.
#[::rust_boot_core::__private::linkme::distributed_slice(rust_boot_core::HEALTH_INDICATORS)]
#[linkme(crate = ::rust_boot_core::__private::linkme)]
static DB_HEALTH: &HealthIndicatorDescriptor = &HealthIndicatorDescriptor::new("db", || {
    use rust_boot_core::health::HealthIndicator;
    std::sync::Arc::new(DbHealth) as std::sync::Arc<dyn HealthIndicator>
});

#[::rust_boot_core::__private::linkme::distributed_slice(rust_boot_core::HEALTH_INDICATORS)]
#[linkme(crate = ::rust_boot_core::__private::linkme)]
static ALIVE_HEALTH: &HealthIndicatorDescriptor = &HealthIndicatorDescriptor::new("alive", || {
    use rust_boot_core::health::HealthIndicator;
    std::sync::Arc::new(Alive) as std::sync::Arc<dyn HealthIndicator>
});

/// CGU anchor — see [`crate::pin_registrations`]. These two statics are the
/// reason the function exists at all: nothing else in the crate references them,
/// so an archive member holding them is a candidate for non-extraction. Naming
/// the indicator types creates the reference that pulls this object file in.
pub(crate) fn pin() {
    use std::any::TypeId;
    std::hint::black_box((TypeId::of::<DbHealth>(), TypeId::of::<Alive>()));
}
