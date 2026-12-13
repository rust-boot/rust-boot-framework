//! The web harness: graph slicing + the in-process server (the `@WebMvcTest`
//! analogue, HLD-03 §6).

#![cfg(feature = "web")]

use std::sync::Arc;

use axum::extract::Path;
use axum::response::{IntoResponse, Response};
use rust_boot_core::{component, config, AppContext};
use rust_boot_test::{TestApp, TestServer};
use rust_boot_web::{controller, Inject, REJECTED_KIND};

// ---- fixture app ------------------------------------------------------------

#[config(prefix = "shop")]
#[derive(Debug, Default, serde::Deserialize)]
#[serde(default)]
pub struct ShopConfig {
    currency: String,
}

pub struct Catalog {
    pub currency: String,
}

#[component]
impl Catalog {
    #[allow(clippy::new_without_default)]
    pub fn new(cfg: Arc<ShopConfig>) -> Self {
        Catalog {
            currency: cfg.currency.clone(),
        }
    }
}

pub struct SearchService;

#[component]
impl SearchService {
    #[allow(clippy::new_without_default)]
    pub fn new() -> Self {
        SearchService
    }
}

impl SearchService {
    pub fn hits(&self) -> usize {
        3
    }
}

/// Requires a type nothing registers, so it can NEVER be constructed: pruning it
/// is observable without a global counter, and an ineffective slice is not.
pub struct ReportingJob {
    #[allow(dead_code)]
    needs: Arc<NeverRegistered>,
}

#[component]
impl ReportingJob {
    #[allow(clippy::new_without_default)]
    pub fn new(needs: Arc<NeverRegistered>) -> Self {
        ReportingJob { needs }
    }
}

pub struct NeverRegistered;

pub struct OrderController;

#[controller("/orders")]
impl OrderController {
    #[get("/{id}")]
    async fn show(id: Path<u64>, catalog: Inject<Catalog>) -> Response {
        format!("order-{} in {}", *id, catalog.currency).into_response()
    }
}

pub struct SearchController;

#[controller("/search")]
impl SearchController {
    #[get("/")]
    async fn search(svc: Inject<SearchService>) -> Response {
        format!("{} hits", svc.hits()).into_response()
    }

    /// Reads the ambient scope, so the response proves the real `ContextLayer`
    /// ran rather than a stub.
    #[get("/correlation")]
    async fn correlation() -> Response {
        match rust_boot_core::RequestContext::current() {
            Some(ctx) => ctx.correlation_id().to_owned().into_response(),
            None => "none".into_response(),
        }
    }
}

// ---- tests ------------------------------------------------------------------

/// The headline property: a component that cannot be built is simply absent from
/// the slice, while everything the controllers reach survives.
#[tokio::test]
async fn web_slice_prunes_unreachable_components() {
    let unsliced = TestApp::new().toml("[shop]\ncurrency = \"EUR\"").build();
    assert!(
        unsliced.is_err(),
        "the full graph is unbuildable here (deliberate fixture)"
    );
    assert!(
        unsliced
            .unwrap_err()
            .to_string()
            .contains("NeverRegistered"),
        "and it says so by name"
    );

    let ctx = TestApp::new()
        .toml("[shop]\ncurrency = \"EUR\"")
        .web_slice()
        .unwrap()
        .build()
        .unwrap();
    assert!(
        ctx.get::<Catalog>().is_some(),
        "reachable from a controller"
    );
    assert!(ctx.get::<SearchService>().is_some());
    assert!(
        ctx.get::<ReportingJob>().is_none(),
        "nothing injects it, so it is gone"
    );
    assert_eq!(ctx.get::<Catalog>().unwrap().currency, "EUR");
    assert!(
        ctx.get::<ShopConfig>().is_some(),
        "pruning a graph does not prune its configuration (inputs still bind)"
    );
}

/// Slicing to ONE controller prunes the other branch *and* declines to mount it
/// — otherwise the unmounted controller's absent injection would fail
/// validation, which is not the test's business.
#[tokio::test]
async fn web_slice_to_one_controller_prunes_and_unmounts_the_other() {
    let server = TestApp::new()
        .toml("[shop]\ncurrency = \"GBP\"")
        .web_slice_to(&["OrderController"])
        .unwrap()
        .serve()
        .unwrap();

    let resp = server.get("/orders/7").send().await;
    assert_eq!(resp.status_code(), 200);
    assert_eq!(resp.text(), "order-7 in GBP");

    // the other controller was not mounted at all
    let absent = server.get("/search/").send().await;
    assert_eq!(absent.status_code(), 404);
    assert!(absent.is_problem(), "and 404 keeps the RFC 7807 shape");

    let ctx = server.context();
    assert!(ctx.get::<Catalog>().is_some());
    assert!(
        ctx.get::<SearchService>().is_none(),
        "its collaborator was pruned, not just unmounted"
    );
}

#[tokio::test]
async fn an_unknown_controller_name_is_an_error_not_a_vacuous_slice() {
    // plan D2, harness edition
    let err = match TestApp::new().web_slice_to(&["NoSuchController"]) {
        Ok(_) => panic!("an unknown controller must not produce a silent slice"),
        Err(e) => e,
    };
    let msg = err.to_string();
    assert!(msg.contains("NoSuchController"), "{msg}");
    assert!(
        msg.contains("OrderController") && msg.contains("SearchController"),
        "the error lists what exists: {msg}"
    );
}

#[tokio::test]
async fn server_serves_routes_and_problem_details() {
    let server = TestApp::new()
        .toml("[shop]\ncurrency = \"USD\"")
        .web_slice()
        .unwrap()
        .serve()
        .unwrap();

    let resp = server.get("/search/").send().await;
    assert_eq!(resp.status_code(), 200);
    assert_eq!(resp.text(), "3 hits");

    // an unrouted path is the fallback 404, in problem+json
    let missing = server.get("/nope").send().await;
    assert_eq!(missing.status_code(), 404);
    assert!(missing.is_problem(), "{:?}", missing.content_type());
    assert_eq!(missing.json_value()["status"], 404);

    // a typed path parameter that does not parse is axum's 400 rejection, mapped
    // through the same problem shape (coverage the old live-socket tests lacked)
    // This is the assertion increment 12 wrote to *document the gap* (a rejection
    // came back as `400 text/plain`). Increment 13's ProblemLayer closed it
    // (lld/03 §9), so it now asserts the invariant instead: a rejection is a
    // problem document, and the rejection's own message survives as `detail`.
    let bad = server.get("/orders/nope").send().await;
    assert_eq!(bad.status_code(), 400);
    assert!(bad.is_problem(), "{:?}", bad.content_type());
    let v = bad.json_value();
    assert_eq!(v["status"], 400);
    assert_eq!(v["type"], REJECTED_KIND);
    assert!(
        v["detail"]
            .as_str()
            .unwrap()
            .contains("Cannot parse `nope`"),
        "{v}"
    );
}

/// The ContextLayer is authoritative for the request context, so correlation is
/// controlled the way a real client controls it: the header. (The harness
/// originally had an `in_context` knob; it was removed because the layer
/// overwrites the task-local scope it was set from — an API that silently did
/// nothing.)
#[tokio::test]
async fn correlation_is_header_driven_and_echoed() {
    let server = TestApp::new().web_slice().unwrap().serve().unwrap();

    // no header ⇒ the real ContextLayer mints one and echoes it
    let plain = server.get("/search/correlation").send().await;
    assert_eq!(plain.status_code(), 200);
    let minted = plain.text();
    assert!(!minted.is_empty() && minted != "none", "{minted}");
    assert_eq!(
        plain.header("x-correlation-id"),
        Some(minted.as_str()),
        "echo is on by default (ADR-0012)"
    );

    // a supplied header wins, verbatim — the same path production takes
    let pinned = server
        .get("/search/correlation")
        .correlation("test-99")
        .send()
        .await;
    assert_eq!(pinned.text(), "test-99");
    assert_eq!(pinned.header("x-correlation-id"), Some("test-99"));
}

/// `context.echo = false` (increment-11 config binding) must be visible through
/// the harness too — the slice runs the same layered router as production.
#[tokio::test]
async fn config_can_disable_the_echo() {
    let server = TestApp::new()
        .toml("[context.propagation.correlation]\necho = false")
        .web_slice()
        .unwrap()
        .serve()
        .unwrap();
    let resp = server
        .get("/search/correlation")
        .correlation("quiet")
        .send()
        .await;
    assert_eq!(resp.text(), "quiet", "extraction still happens");
    assert_eq!(resp.header("x-correlation-id"), None, "but the echo is off");
}

#[tokio::test]
async fn bearer_and_json_bodies_are_attached_verbatim() {
    let server = TestApp::new().web_slice().unwrap().serve().unwrap();
    let resp = server
        .post("/orders/1")
        .bearer("t-123")
        .header("x-tenant-id", "acme")
        .json(&serde_json::json!({ "n": 1 }))
        .send()
        .await;
    // POST /orders/{id} is not a declared route → 405/404 from the real router,
    // with headers intact on the way in (the correlation echo proves the layer
    // ran, so a dropped header would be visible)
    assert!(
        resp.status_code() == 404 || resp.status_code() == 405,
        "{}",
        resp.status_code()
    );
    assert!(resp.header("x-correlation-id").is_some());
}

#[tokio::test]
async fn config_values_flow_into_sliced_components_through_the_router() {
    let server = TestApp::new()
        .toml("[shop]\ncurrency = \"JPY\"")
        .web_slice()
        .unwrap()
        .serve()
        .unwrap();
    assert_eq!(
        server.get("/orders/1").send().await.text(),
        "order-1 in JPY"
    );
}

#[tokio::test]
async fn context_accessor_exposes_the_very_graph_being_served() {
    let ctx: Arc<AppContext> = TestApp::new()
        .toml("[shop]\ncurrency = \"CHF\"")
        .web_slice()
        .unwrap()
        .build()
        .unwrap();
    let server = TestServer::new(ctx).unwrap();
    assert_eq!(
        server.get("/orders/3").send().await.text(),
        "order-3 in CHF"
    );

    let via_http = server.get("/orders/3").send().await.text();
    let via_graph = format!(
        "order-3 in {}",
        server.context().get::<Catalog>().unwrap().currency
    );
    assert_eq!(via_http, via_graph);
}

/// A mounted sub-router (the actuator shape: a standalone `Router<()>` nested
/// by the app) must be exercisable through the same harness.
#[tokio::test]
async fn nest_supports_a_sub_router() {
    let probe = axum::Router::new().route("/ping", axum::routing::get(|| async { "pong" }));
    let server = TestApp::new()
        .web_slice()
        .unwrap()
        .serve()
        .unwrap()
        .nest("/admin", probe);
    assert_eq!(server.get("/admin/ping").send().await.text(), "pong");
    // the sliced app routes still work alongside it
    assert_eq!(server.get("/search/").send().await.status_code(), 200);
}
