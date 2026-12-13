//! Actuator endpoint tests driven by `rust-boot-test`'s in-process harness:
//! `TestServer::nest` keeps the endpoint paths verbatim, `TestApp` supplies a
//! fully isolated config (increment-12 plan D6). This test binary registers the
//! process's health indicators via the core `HEALTH_INDICATORS` slice
//! (per-binary linkme slices, the increment-5 discipline).

use axum::http::StatusCode;
use rust_boot_actuator::{router, AppInfo};
use rust_boot_core::health::{
    ComponentHealth, Health, HealthGroup, HealthIndicator, HealthIndicatorDescriptor, HealthStatus,
};
use rust_boot_core::AppContext;
use rust_boot_test::{TestApp, TestServer};
use std::collections::BTreeMap;
use std::sync::Arc;

macro_rules! ind {
    ($sl:ident, $name:literal, $ty:ident, $group:expr, $status:expr) => {
        #[derive(Default)]
        struct $ty;

        #[rust_boot_core::async_trait]
        impl HealthIndicator for $ty {
            fn name(&self) -> &'static str {
                $name
            }
            fn group(&self) -> HealthGroup {
                $group
            }
            async fn check(&self, _ctx: &AppContext) -> ComponentHealth {
                let mut m = BTreeMap::new();
                m.insert("by".to_owned(), $name.to_owned());
                ComponentHealth {
                    status: $status,
                    details: m,
                }
            }
        }

        // The test binary owns its slice iteration — a direct linkme dep
        // suffices (the crate= redirect is for macro-emitted code, ADR-0007).
        #[linkme::distributed_slice(rust_boot_core::HEALTH_INDICATORS)]
        static $sl: &HealthIndicatorDescriptor =
            &HealthIndicatorDescriptor::new($name, || Arc::new($ty));
    };
}

ind!(
    UP_SLICE,
    "up",
    UpIndicator,
    HealthGroup::Liveness,
    HealthStatus::Up
);
ind!(
    DOWN_SLICE,
    "down",
    DownIndicator,
    HealthGroup::Readiness,
    HealthStatus::Down
);
ind!(
    BOTH_SLICE,
    "both",
    BothIndicator,
    HealthGroup::Both,
    HealthStatus::Up
);

/// The context the endpoints read: harness-isolated config plus the app-owned
/// `AppInfo` leaf.
fn ctx() -> Arc<AppContext> {
    TestApp::new()
        .toml(
            r#"
            app-name = "svc"
            server.password = "hunter2"
            db.url = "postgres://admin:hunter2@pg:5432/app"
            observability.service-name = "actuator-test"
            "#,
        )
        .register(Arc::new(AppInfo(serde_json::json!({
            "app": { "name": "demo", "version": "1.2.3" }
        }))))
        .build()
        .expect("actuator graph builds")
}

/// The actuator sub-router merged into a harness-served root router — the shape
/// an app composes in production (`nest("/actuator", …)`), merged here instead so
/// the endpoint paths stay exactly as the tests name them (axum forbids
/// `nest("/")`, and a root mount is what this suite's `/health` URIs assume).
fn server_with(ctx: Arc<AppContext>) -> TestServer {
    let actuator = router(Arc::clone(&ctx));
    TestServer::new(ctx)
        .expect("root router builds")
        .merge(actuator)
}

fn server() -> TestServer {
    server_with(ctx())
}

async fn get_json(uri: &str) -> (StatusCode, serde_json::Value) {
    let resp = server().get(uri).send().await;
    (resp.status(), resp.json_value())
}

#[tokio::test]
async fn health_aggregates_groups_and_maps_status_code() {
    // whole document: down indicator => 503, all three components listed
    let (status, json) = get_json("/health").await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(json["status"], "DOWN");
    assert_eq!(json["components"].as_object().unwrap().len(), 3);

    // liveness group: only liveness+both => all up => 200
    let (status, json) = get_json("/health?group=liveness").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json["status"], "UP");
    let comps = json["components"].as_object().unwrap();
    assert!(comps.contains_key("up") && comps.contains_key("both"));
    assert!(!comps.contains_key("down"));

    // readiness: down + both => 503
    let (status, json) = get_json("/health?group=readiness").await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(json["status"], "DOWN");
}

#[tokio::test]
async fn info_serves_registered_app_info() {
    let (status, json) = get_json("/info").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json["app"]["name"], "demo");

    // No AppInfo registered => {}. Built through the harness: the previous
    // `AppContext::builder().build()` here called `Config::load()`, so this
    // assertion depended on the cwd having no application.toml.
    let bare = TestApp::new().build().unwrap();
    let resp = server_with(bare).get("/info").send().await;
    assert_eq!(resp.json_value(), serde_json::json!({}));
}

#[tokio::test]
async fn env_redacts_keys_and_url_userinfo() {
    let (status, json) = get_json("/env").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json["server"]["password"], "[REDACTED]");
    // benign sibling key survives
    assert_eq!(json["app-name"], "svc");
    // the password inside the datasource URL is scrubbed
    let url = json["db"]["url"].as_str().unwrap();
    assert!(!url.contains("hunter2"), "{url}");
    assert!(url.starts_with("postgres://***@"), "{url}");
    // config components bound from this config are visible as the raw tree
    assert_eq!(json["observability"]["service-name"], "actuator-test");
}

#[tokio::test]
async fn components_enumerates_descriptor_slices() {
    let (status, json) = get_json("/components").await;
    assert_eq!(status, StatusCode::OK);
    // This test binary registers no #[component]/#[config] structs (the
    // AppInfo leaf is builder-time, not a descriptor), so the arrays are
    // present but empty — asserting shape + array-ness, not content.
    assert!(json["components"].is_array());
    assert!(json["config_components"].is_array());
}

#[tokio::test]
async fn metrics_reports_503_without_recorder() {
    // This binary never installs a recorder (the exposition test lives in
    // its own binary where install-once is deterministic).
    let resp = server().get("/metrics").send().await;
    assert_eq!(resp.status(), StatusCode::SERVICE_UNAVAILABLE);
}

/// compile-time witness: the aggregate helper is usable without HTTP
#[test]
fn health_doc_serde() {
    let mut m = BTreeMap::new();
    m.insert(
        "x".to_owned(),
        ComponentHealth {
            status: HealthStatus::OutOfService,
            details: BTreeMap::new(),
        },
    );
    let h = Health::aggregate(m);
    assert_eq!(h.status, HealthStatus::OutOfService);
}
