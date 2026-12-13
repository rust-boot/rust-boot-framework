//! OTLP exporter construction (no collector required — this proves the
//! HTTP/reqwest path builds; delivery is exercised by whoever runs one).

use rust_boot_observability::{build_provider, ObservabilityConfig};

#[test]
fn otlp_http_exporter_builds_from_endpoint() {
    let cfg = ObservabilityConfig {
        otlp_endpoint: Some("http://127.0.0.1:4318/v1/traces".into()),
        ..Default::default()
    };
    let provider = build_provider(&cfg).expect("OTLP/HTTP batch exporter constructs");
    drop(provider);
}

#[test]
fn local_provider_builds_without_endpoint() {
    let provider = build_provider(&ObservabilityConfig::default()).unwrap();
    drop(provider);
}
