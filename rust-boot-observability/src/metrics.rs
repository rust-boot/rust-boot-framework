//! Metrics recorder installation (LLD-08 §5, increment 8 plan D4).
//!
//! Recording is this crate's job; exposition over HTTP is actuator's
//! (increment 10). The Prometheus recorder is installed at most once per
//! process; the handle's scrape text is available via [`prometheus_scrape`].

use std::sync::OnceLock;

/// Installed recorder handle (None when no recorder was ever installed —
/// e.g. an app that never calls `observability::init`).
static PROMETHEUS: OnceLock<Option<metrics_exporter_prometheus::PrometheusHandle>> =
    OnceLock::new();

/// Install the process-global Prometheus recorder (idempotent: reports
/// whether a recorder is installed after this call, never installs twice).
///
/// `rust-boot-observability::init` calls this; apps or tests that want the
/// metrics pipeline WITHOUT the tracing subscriber can call it directly —
/// `prometheus_scrape()` then returns the same handle either way.
pub fn install_recorder() -> bool {
    let guard = PROMETHEUS.get_or_init(|| {
        metrics_exporter_prometheus::PrometheusBuilder::new()
            .install_recorder()
            .ok()
    });
    guard.is_some()
}

/// Scrape text of the installed Prometheus recorder, or `None` when no
/// recorder is installed (the `metrics` facade calls in web then cost
/// nothing and record nothing).
pub fn prometheus_scrape() -> Option<String> {
    PROMETHEUS.get()?.as_ref().map(|h| h.render())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scrape_reflects_recorded_counters() {
        // NOTE: recorder install is process-global and once-only; this
        // binary is `rust-boot-observability`'s unit-test process, so it is
        // the sole installer here.
        assert!(install_recorder(), "first install succeeds");
        assert!(
            install_recorder(),
            "second call reports the existing recorder"
        );
        metrics::counter!("test_requests_total", "route" => "x").increment(1);
        let text = prometheus_scrape().expect("recorder installed");
        assert!(text.contains("test_requests_total"), "{text}");
    }
}
