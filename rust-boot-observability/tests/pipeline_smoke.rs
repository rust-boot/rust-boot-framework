//! Global-subscriber smoke test. The process subscriber is install-once,
//! so this binary runs ONE sequential test for the whole pipeline story
//! (each integration-test binary owns its globals — same discipline as
//! the linkme slices in increment 5).

use rust_boot_observability::{init, ObservabilityConfig, ObservabilityError};

#[test]
fn local_pipeline_installs_once_and_records() {
    let cfg = ObservabilityConfig {
        service_name: "smoke-app".into(),
        log_filter: "warn,smoke=info".into(),
        json_logs: true, // also exercises the JSON formatter construction
        otlp_endpoint: None,
    };

    let guard = init(&cfg).expect("first install wins");
    assert!(
        rust_boot_observability::prometheus_scrape().is_some(),
        "init installs the metrics recorder (D4)"
    );

    tracing::info!(target: "smoke", "logged under the pipeline");

    // install-once contract, asserted deterministically in-thread:
    let again = init(&cfg);
    assert!(
        matches!(again, Err(ObservabilityError::AlreadyInstalled)),
        "second install must report the existing pipeline, not stack"
    );

    guard.shutdown().expect("provider shuts down cleanly");
}
