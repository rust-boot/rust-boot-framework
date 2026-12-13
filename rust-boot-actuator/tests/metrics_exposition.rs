//! `/metrics` with a recorder installed — its own binary so the
//! process-global Prometheus recorder install is deterministic (plan §Risks).
//! Driven by the test harness, which also keeps the context's config isolated.

use rust_boot_actuator::router;
use rust_boot_test::{TestApp, TestServer};

#[tokio::test]
async fn metrics_exposes_prometheus_text_when_recorder_present() {
    // Install the recorder outside init() — the standalone entry point.
    assert!(
        rust_boot_observability::install_recorder(),
        "first install in this binary"
    );
    metrics::counter!("actuator_probe_total", "route" => "/x").increment(1);

    let ctx = TestApp::new().build().expect("isolated graph builds");
    let actuator = router(ctx.clone());
    let resp = TestServer::new(ctx)
        .expect("root router builds")
        .merge(actuator)
        .get("/metrics")
        .send()
        .await;

    assert_eq!(resp.status_code(), 200);
    let ct = resp.header("content-type").unwrap_or("<absent>");
    assert!(ct.starts_with("text/plain"), "{ct}");
    let text = resp.text();
    assert!(
        text.contains("actuator_probe_total"),
        "recorded counter present: {text}"
    );
}
