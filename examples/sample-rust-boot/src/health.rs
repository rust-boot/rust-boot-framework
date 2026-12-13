//! Actuator health indicators: a SQLite readiness probe plus process
//! liveness. Mounted under `/actuator/health` (public, unlike `/api/**`).

use std::collections::BTreeMap;

use rust_boot_core::{
    AppContext, ComponentHealth, HealthGroup, HealthIndicator, HealthIndicatorDescriptor,
};
use sea_orm::{ConnectionTrait, DatabaseConnection, DbBackend, Statement};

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
            let mut details = BTreeMap::new();
            details.insert("error".into(), "no DatabaseConnection component".into());
            return ComponentHealth::down_with(details);
        };
        let statement = Statement::from_string(DbBackend::Sqlite, "SELECT 1".to_owned());
        match db.execute_raw(statement).await {
            Ok(_) => ComponentHealth::up(),
            Err(error) => {
                let mut details = BTreeMap::new();
                details.insert(
                    "error".into(),
                    error.to_string().chars().take(120).collect(),
                );
                ComponentHealth::down_with(details)
            }
        }
    }
}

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

pub(crate) fn pin() {
    use std::any::TypeId;
    std::hint::black_box((TypeId::of::<DbHealth>(), TypeId::of::<Alive>()));
}
