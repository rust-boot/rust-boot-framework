//! `rust-boot-actuator` — operational endpoints, routing + serialization
//! only (LLD-05, ADR-0006 §6): health comes from core's `HEALTH_INDICATORS`
//! slice, config from `AppContext::config()`, metrics text from
//! `rust-boot-observability`'s Prometheus handle. No instance downcasting
//! (ADR-0008), no bespoke metric code (LLD-05 §5).
//!
//! **`/components`, not `/beans`** — the registry's own vocabulary is
//! `#[component]`/`ComponentDescriptor` (the Spring analogue is recorded in
//! the mapping table); the LLD's `BeanView` sketch also predates TypeId-only
//! DI, so the view carries no `name`/`features` fields.
//!
//! Mount it explicitly — that IS the feature gate (LLD-05 §1 reconciled):
//!
//! ```ignore
//! let app = build_root_router(Arc::clone(&ctx))?
//!     .nest("/actuator", rust_boot_actuator::router(ctx));
//! ```
//!
//! Endpoints:
//! - `GET /health[?group=liveness|readiness]` — aggregate over registered
//!   indicators; `503` when `Down`/`OutOfService` (Spring default
//!   behavior), `200` otherwise, `{}` status `UNKNOWN` when none registered.
//! - `GET /info` — the app's [`AppInfo`] component, `{}` when absent
//!   (the actuator crate cannot know the app's own metadata).
//! - `GET /metrics` — Prometheus text (`text/plain; version=0.0.4`);
//!   `503` when no recorder is installed (explicit over an empty `200`).
//! - `GET /env` — merged config as JSON, secret-shaped keys redacted
//!   (ADR-0013; see [the `env` module](mod@env)).
//! - `GET /components` — descriptor slices, sorted, deterministic.

pub mod env;

use axum::extract::{Extension, Query};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use rust_boot_core::health::{aggregate_health, HealthStatus};
use rust_boot_core::{component_descriptors, config_component_descriptors, AppContext};
use serde::Deserialize;

/// App-supplied `/info` payload: register as a concrete singleton —
/// `ContextBuilder::register(Arc::new(AppInfo(serde_json::json!({...}))))`.
/// The actuator crate cannot mint app metadata itself (`CARGO_PKG_*` would
/// describe *this* crate).
#[derive(Clone, Debug)]
pub struct AppInfo(pub serde_json::Value);

/// Build the actuator sub-`Router` (stateless: context rides an
/// `Extension`), for the app to `nest` under `/actuator` (or anywhere).
pub fn router(ctx: std::sync::Arc<AppContext>) -> Router<()> {
    Router::new()
        .route("/health", get(health))
        .route("/info", get(info))
        .route("/metrics", get(metrics))
        .route("/env", get(env_endpoint))
        .route("/components", get(components))
        .layer(Extension(ctx))
}

// ---- /health -----------------------------------------------------------------

#[derive(Debug, Deserialize)]
struct HealthQuery {
    group: Option<String>,
}

async fn health(
    Extension(ctx): Extension<std::sync::Arc<AppContext>>,
    Query(q): Query<HealthQuery>,
) -> Response {
    let group = match q.group.as_deref() {
        Some("liveness") => Some(rust_boot_core::health::HealthGroup::Liveness),
        Some("readiness") => Some(rust_boot_core::health::HealthGroup::Readiness),
        _ => None, // absent or unrecognized filter value ⇒ whole document
    };
    let doc = aggregate_health(&ctx, group).await;
    let status = match doc.status {
        HealthStatus::Down | HealthStatus::OutOfService => StatusCode::SERVICE_UNAVAILABLE,
        _ => StatusCode::OK,
    };
    (status, Json(doc)).into_response()
}

// ---- /info --------------------------------------------------------------------

async fn info(Extension(ctx): Extension<std::sync::Arc<AppContext>>) -> Json<serde_json::Value> {
    match ctx.get::<AppInfo>() {
        Some(info) => Json(info.0.clone()),
        None => Json(serde_json::json!({})),
    }
}

// ---- /metrics -----------------------------------------------------------------

async fn metrics() -> Response {
    match rust_boot_observability::prometheus_scrape() {
        Some(text) => (
            StatusCode::OK,
            [("content-type", "text/plain; version=0.0.4; charset=utf-8")],
            text,
        )
            .into_response(),
        None => (
            StatusCode::SERVICE_UNAVAILABLE,
            "no metrics recorder installed — call rust_boot_observability::init() or install_recorder()",
        )
            .into_response(),
    }
}

// ---- /env -----------------------------------------------------------------------

async fn env_endpoint(
    Extension(ctx): Extension<std::sync::Arc<AppContext>>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    let raw: serde_json::Value = ctx
        .config()
        .extract()
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(env::redact(raw)))
}

// ---- /components -------------------------------------------------------------

#[derive(serde::Serialize)]
struct ComponentView {
    type_name: &'static str,
    /// `TypeId` display — stable within a build, not across (ADR-0008:
    /// the id is identity, never a lookup key here; shown for diagnostics).
    type_id: String,
    deps: Vec<&'static str>,
    lifecycle: bool,
}

#[derive(serde::Serialize)]
struct ConfigView {
    type_name: &'static str,
    prefix: &'static str,
}

#[derive(serde::Serialize)]
struct ComponentsView {
    components: Vec<ComponentView>,
    config_components: Vec<ConfigView>,
}

async fn components() -> Json<ComponentsView> {
    Json(ComponentsView {
        components: component_descriptors()
            .into_iter()
            .map(|d| ComponentView {
                type_name: d.type_name,
                type_id: format!("{:?}", (d.type_id)()),
                deps: d.deps.iter().map(|dep| (dep.type_name)()).collect(),
                lifecycle: d.as_lifecycle.is_some(),
            })
            .collect(),
        config_components: config_component_descriptors()
            .into_iter()
            .map(|d| ConfigView {
                type_name: d.type_name,
                prefix: d.prefix,
            })
            .collect(),
    })
}
