//! Global-subscriber smoke test. The process subscriber is install-once,
//! so this binary runs ONE sequential test for the whole pipeline story
//! (each integration-test binary owns its globals — same discipline as
//! the linkme slices in increment 5).

use rust_boot_observability::{init, LogFormat, ObservabilityConfig, ObservabilityError};

#[test]
fn local_pipeline_installs_once_and_records() {
    let cfg = ObservabilityConfig {
        service_name: "smoke-app".into(),
        log_filter: "warn,smoke=info".into(),
        json_logs: true, // also exercises the JSON formatter construction
        ..Default::default()
    };

    let guard = init(&cfg).expect("first install wins");
    assert!(
        rust_boot_observability::prometheus_scrape().is_some(),
        "init installs the metrics recorder (D4)"
    );

    tracing::info!(target: "smoke", "logged under the pipeline");

    // ADR-0021: a bad pattern is a startup error, checked before the
    // install-once guard (never a silently dropped segment).
    let bad = ObservabilityConfig {
        log_format: Some(LogFormat::Pattern),
        log_pattern: "%-5p %q".into(),
        ..Default::default()
    };
    assert!(
        matches!(init(&bad), Err(ObservabilityError::BadPattern(_))),
        "unknown pattern tokens must abort startup"
    );

    // install-once contract, asserted deterministically in-thread:
    let again = init(&cfg);
    assert!(
        matches!(again, Err(ObservabilityError::AlreadyInstalled)),
        "second install must report the existing pipeline, not stack"
    );

    guard.shutdown().expect("provider shuts down cleanly");
}
