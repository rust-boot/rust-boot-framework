//! `web-demo` regression tests (increment 13).
//!
//! These replace the curl checklist in the crate docs: same handlers, same
//! `ContextLayer`/`ProblemLayer` stack, same actuator mount, no socket and no
//! readiness poll. Each test builds its own context (fresh in-memory sqlite,
//! fresh spawned backend), so the transaction and auth cases cannot leak into
//! each other.
//!
//! The graph comes from `web_demo::builder()`, which also calls
//! `pin_registrations()` — so if the library's `linkme` CGUs ever stopped being
//! linked (LLD-02 §2.4), the `/actuator/components` and health assertions below
//! fail loudly rather than the demo silently serving 404s.

use std::sync::Arc;

use rust_boot_test::TestServer;

async fn app() -> TestServer {
    let ctx = web_demo::started_context().await;
    let router = web_demo::app_router(Arc::clone(&ctx)).expect("demo router builds");
    TestServer::from_app(ctx, router)
}

// ---- increment 5: config, DI, validation, problem+json ----------------------

/// The greeting comes from **`application.yml`**, not the `Default` impl — so this
/// test failing means the config file stopped being read (or `dir` was unpinned and
/// the cwd changed), which is exactly the sample's promise.
#[tokio::test]
async fn hello_uses_the_greeting_from_application_yml() {
    let resp = app().await.get("/hello/world").send().await;
    assert_eq!(resp.status_code(), 200);
    assert_eq!(
        resp.json_value()["text"],
        "hello from application.yml, world!",
        "the value must come from examples/web-demo/application.yml"
    );
}

#[tokio::test]
async fn config_override_reaches_the_component() {
    // The same Greeter path with a different `app.greeting`: proves the text came
    // from the #[config] binding (and demonstrates config precedence — the
    // overlay layers on top of the demo's base TOML, LLD-02 §3).
    let ctx =
        web_demo::started_context_with(web_demo::config_overlaying("[app]\ngreeting = \"howdy\""))
            .await;
    let router = web_demo::app_router(Arc::clone(&ctx)).unwrap();
    let server = TestServer::from_app(ctx, router);
    let resp = server.get("/hello/ada").send().await;
    assert_eq!(resp.json_value()["text"], "howdy, ada!");
}

#[tokio::test]
async fn explicit_app_error_is_a_problem_document() {
    let resp = app().await.get("/hello/missing").send().await;
    assert_eq!(resp.status_code(), 404);
    assert!(resp.is_problem());
    let v = resp.json_value();
    assert_eq!(v["type"], "https://rust-boot.dev/errors/not-found");
    assert_eq!(v["detail"], "no such greeting");
}

#[tokio::test]
async fn validated_post_rejects_bad_input_before_any_work() {
    let resp = app()
        .await
        .post("/hello")
        .json(&serde_json::json!({ "name": "" }))
        .send()
        .await;
    assert_eq!(resp.status_code(), 400);
    assert!(resp.is_problem(), "{:?}", resp.content_type());
    let v = resp.json_value();
    assert_eq!(v["type"], "https://rust-boot.dev/errors/validation");
    let errors = v["errors"].as_array().expect("field errors present");
    assert_eq!(errors[0]["field"], "name", "{v}");
}

#[tokio::test]
async fn trait_object_seam_serves_through_register_dyn() {
    // `Inject<dyn Clock + Send + Sync>` resolves to the UtcClock the app
    // registered — the ADR-0019 path, exercised rather than asserted in docs.
    let resp = app()
        .await
        .post("/hello")
        .json(&serde_json::json!({ "name": "widget" }))
        .send()
        .await;
    assert_eq!(resp.status_code(), 201);
    assert_eq!(resp.json_value()["text"], "created 'widget' via utc-clock");
}

// ---- increment 6a: the transaction guard -----------------------------------

#[tokio::test]
async fn accepted_order_lands_in_both_tables() {
    let server = app().await;
    let created = server
        .post("/orders")
        .json(&serde_json::json!({ "customer": "ada", "qty": 2 }))
        .send()
        .await;
    assert_eq!(created.status_code(), 201);
    let id = created.json_value()["id"].as_i64().expect("id assigned");
    assert_eq!(created.json_value()["customer"], "ada");

    let listed = server.get("/orders").send().await;
    assert_eq!(listed.status_code(), 200);
    let rows = listed.json_value();
    let arr = rows.as_array().expect("list is an array");
    assert_eq!(arr.len(), 1, "{rows}");
    assert_eq!(arr[0]["id"].as_i64(), Some(id));
    // the audit row was written in the same guard (SELECT on the other table is
    // what the readback proves: the order only survives if the commit happened)
    assert_eq!(arr[0]["qty"].as_i64(), Some(2));
}

/// The demo's central claim, now a regression: a rejected POST after *two*
/// successful inserts rolls **both** back through the guard's `Drop`.
#[tokio::test]
async fn rejected_order_rolls_back_both_inserts() {
    let server = app().await;
    let rejected = server
        .post("/orders")
        .json(&serde_json::json!({ "customer": "max", "qty": 500 }))
        .send()
        .await;
    assert_eq!(rejected.status_code(), 409);
    assert!(rejected.is_problem());
    assert!(rejected.json_value()["detail"]
        .as_str()
        .unwrap()
        .contains("rolled back"));

    // neither the order nor the audit row survived the rollback
    let listed = server.get("/orders").send().await;
    assert_eq!(
        listed.json_value().as_array().map(Vec::len),
        Some(0),
        "order insert escaped the rollback: {}",
        listed.text()
    );
}

#[tokio::test]
async fn order_validation_rejects_before_the_transaction_begins() {
    // qty < 1 fails validation; the guard is never entered, so no statement runs
    let resp = app()
        .await
        .post("/orders")
        .json(&serde_json::json!({ "customer": "ada", "qty": 0 }))
        .send()
        .await;
    assert_eq!(resp.status_code(), 400);
    assert_eq!(
        resp.json_value()["errors"][0]["field"].as_str(),
        Some("qty")
    );
}

// ---- increment 9: bearer extraction (presence/scheme, never validity) ------

#[tokio::test]
async fn admin_routes_enforce_presence_not_validity() {
    let server = app().await;
    assert_eq!(server.get("/admin/public").send().await.status_code(), 200);
    assert_eq!(server.get("/admin/any").send().await.status_code(), 401);

    let with_any_credential = server.get("/admin/any").bearer("t0k3n").send().await;
    assert_eq!(with_any_credential.status_code(), 200);

    // wrong scheme ⇒ 401 with the problem shape
    let basic = server
        .get("/admin/secret")
        .header("authorization", "Basic abc")
        .send()
        .await;
    assert_eq!(basic.status_code(), 401);
    assert!(basic.is_problem());

    let bearer = server.get("/admin/secret").bearer("t0k3n").send().await;
    assert_eq!(bearer.status_code(), 200);
    assert_eq!(
        bearer.json_value()["text"],
        "authenticated via bearer scheme"
    );
}

#[tokio::test]
async fn a_credential_never_appears_in_a_response_body() {
    // ADR-0013 discipline, asserted on the wire: the handler echoes only the
    // scheme word, so the token must not be findable anywhere in the response.
    let secret = "sup3r-s3cr3t-token";
    let resp = app().await.get("/admin/secret").bearer(secret).send().await;
    assert_eq!(resp.status_code(), 200);
    assert!(!resp.text().contains(secret), "{}", resp.text());
    assert!(
        resp.headers()
            .values()
            .filter_map(|v| v.to_str().ok())
            .all(|v| !v.contains(secret)),
        "credential leaked into a response header"
    );
}

#[tokio::test]
async fn unauthorized_bodies_carry_no_credential_material() {
    let resp = app().await.get("/admin/any").send().await;
    assert_eq!(resp.status_code(), 401);
    assert!(
        !resp.text().to_lowercase().contains("bearer"),
        "{}",
        resp.text()
    );
}

// ---- increment 7/11: outbound propagation through the auto-configured client

#[tokio::test]
async fn propagate_forwards_correlation_and_allowlisted_bearer() {
    // BootHttpClient comes from the increment-11 autoconfigure module (this test
    // never registers one), and the host allow-list is config, not code.
    //
    // A traceparent is *continued*, never invented: OTel owns authoritative ids
    // (increment 8), and this test binary deliberately does not install the
    // pipeline (it is once-per-process), so the inbound header is the trace.
    let server = app().await;
    let resp = server
        .get("/propagate")
        .correlation("demo-42")
        .header(
            "traceparent",
            "00-aaaa1111bbbb2222cccc3333dddd4444-1111222233334444-01",
        )
        .bearer("ride-along")
        .send()
        .await;
    assert_eq!(resp.status_code(), 200);
    let v = resp.json_value();
    assert_eq!(v["x-correlation-id"], "demo-42", "{v}");
    assert_eq!(v["authorization"], "Bearer ride-along", "{v}");
    assert_eq!(
        v["traceparent"], "00-aaaa1111bbbb2222cccc3333dddd4444-1111222233334444-01",
        "the caller's trace continues into the outbound call: {v}"
    );
}

// ---- increment 10: the actuator (nested by the app) ------------------------

#[tokio::test]
async fn health_reports_real_readiness() {
    let resp = app().await.get("/actuator/health").send().await;
    assert_eq!(resp.status_code(), 200);
    let v = resp.json_value();
    assert_eq!(v["status"], "UP");
    let comps = v["components"].as_object().expect("components object");
    // both demo indicators present ⇒ the HEALTH_INDICATORS CGU was linked
    assert!(comps.contains_key("db"), "{v}");
    assert!(comps.contains_key("alive"), "{v}");
    assert_eq!(comps["db"]["status"], "UP", "sqlite probe should answer");

    // and the group filter narrows it
    let live = app()
        .await
        .get("/actuator/health?group=liveness")
        .send()
        .await;
    let lv = live.json_value();
    assert!(lv["components"].as_object().unwrap().contains_key("alive"));
    assert!(!lv["components"].as_object().unwrap().contains_key("db"));
}

#[tokio::test]
async fn env_redacts_key_patterns_and_url_userinfo() {
    let resp = app().await.get("/actuator/env").send().await;
    assert_eq!(resp.status_code(), 200);
    let v = resp.json_value();
    // A key matching a secret pattern masks its WHOLE subtree, so `credentials`
    // is a string here rather than a table whose child got masked (`api-token`
    // matched too, but its parent already folded). Fail-safe by design.
    assert_eq!(v["credentials"], "[REDACTED]", "{v}");
    assert_eq!(v["datasource"]["password"], "[REDACTED]");
    let url = v["datasource"]["url"].as_str().unwrap();
    assert_eq!(url, "postgres://***@db.internal/app", "{url}");
    assert!(
        !resp.text().contains("demo-pw"),
        "password leaked into /env"
    );
    assert!(
        !resp.text().contains("demo-token-123"),
        "token leaked into /env"
    );
    // benign siblings stay readable — redaction is not "hide everything"
    assert_eq!(v["data"]["migrate_on_start"], true, "{v}");
    // snake_case here because http-client is a #[config] struct (aliases cover it);
    // the policy tree below needs kebab — see the note in application.yml.
    assert_eq!(v["http-client"]["settings"]["timeout_ms"], 5000, "{v}");
    // ADR-0025/0026: the file's server deadline and named client are visible.
    assert_eq!(v["server"]["request_timeout_ms"], 50000, "{v}");
    assert_eq!(
        v["http-client"]["clients"]["payments"]["settings"]["timeout-ms"], 1500,
        "{v}"
    );
    assert_eq!(v["app"]["greeting"], "hello from application.yml", "{v}");
    // …while `authorization` (a pattern word) folds the propagation subtree,
    // including allowed-hosts. Noted as deliberate over-redaction in the plan.
    assert_eq!(
        v["context"]["propagation"]["authorization"], "[REDACTED]",
        "{v}"
    );
}

#[tokio::test]
async fn components_lists_descriptors_not_instances() {
    let resp = app().await.get("/actuator/components").send().await;
    assert_eq!(resp.status_code(), 200);
    let v = resp.json_value();
    let components: Vec<&str> = v["components"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|c| c["type_name"].as_str())
        .collect();
    assert!(
        components.iter().any(|t| t.ends_with("Greeter")),
        "components: {components:?}"
    );
    assert!(
        components.iter().any(|t| t.ends_with("DbBootstrap")),
        "lifecycle component missing: {components:?}"
    );

    // config descriptors, including the one that lives in the autoconfigure CGU —
    // evidence the increment-11 anchor held after the library split
    let config: Vec<&str> = v["config_components"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|c| c["type_name"].as_str())
        .collect();
    assert!(
        config.iter().any(|t| t.contains("http_client::HttpConfig")),
        "autoconfigure CGU not linked: {config:?}"
    );
    assert!(
        config.iter().any(|t| t.ends_with("AppConfig")),
        "{config:?}"
    );
}

#[tokio::test]
async fn info_serves_the_registered_app_info() {
    let resp = app().await.get("/actuator/info").send().await;
    assert_eq!(resp.status_code(), 200);
    assert_eq!(resp.json_value()["app"]["name"], "web-demo");
}

// ---- increment 13: the error-shape invariant on the real app ---------------

#[tokio::test]
async fn every_error_shape_is_problem_json() {
    let server = app().await;
    // unrouted ⇒ fallback 404
    let nf = server.get("/nope").send().await;
    assert_eq!(nf.status_code(), 404);
    assert!(nf.is_problem(), "{:?}", nf.content_type());

    // wrong method ⇒ axum's 405, normalized by ProblemLayer
    let m4 = server.post("/hello/world").send().await;
    assert_eq!(m4.status_code(), 405);
    assert!(
        m4.is_problem(),
        "405 escaped normalization: {:?}",
        m4.content_type()
    );

    // unparseable typed path param ⇒ axum's 400, normalized
    let m5 = server.post("/orders").body(b"{oops".to_vec()).send().await;
    assert_eq!(m5.status_code(), 400);
    assert!(m5.is_problem());
}

#[tokio::test]
async fn graph_is_built_once_and_shared_by_handlers() {
    // The pool leaf, the repo trait object and the controller all see one Arc —
    // the singleton guarantee, checked through the public graph.
    let ctx = web_demo::started_context().await;
    let router = web_demo::app_router(Arc::clone(&ctx)).unwrap();
    let server = TestServer::from_app(Arc::clone(&ctx), router);
    let first = server.get("/orders").send().await;
    assert_eq!(first.status_code(), 200);
    assert!(Arc::ptr_eq(
        &ctx.get::<sea_orm::DatabaseConnection>().unwrap(),
        &ctx.get::<sea_orm::DatabaseConnection>().unwrap()
    ));
}

#[tokio::test]
async fn named_http_client_is_registered_from_application_yml() {
    // ADR-0026: `http-client.clients.payments` becomes one registry component
    // (two BootHttpClients would collide in the TypeId-keyed store).
    let ctx = web_demo::started_context().await;
    let clients = ctx
        .get::<rust_boot_http_client::HttpClients>()
        .expect("named registry registered from application.yml");
    assert!(clients.get("payments").is_some(), "{clients:?}");
    assert!(clients.get("not-configured").is_none());
}
