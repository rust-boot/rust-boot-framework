//! The `observability.*` config subtree (LLD-08 §5, shape resolved here).

/// Bound by the `#[config(prefix = "observability")]` descriptor; injected
/// as `Arc<ObservabilityConfig>`. An absent `observability` section yields
/// all defaults (never an error).
#[rust_boot_core::config(prefix = "observability", strict)]
#[derive(Debug, Clone, serde::Deserialize)]
#[serde(default)]
pub struct ObservabilityConfig {
    /// Value for the span `service` field and the tracer instrumentation
    /// library name.
    pub service_name: String,
    /// `EnvFilter` directive for the fmt layer (`RUST_LOG` still wins if
    /// set — the process environment is the conventional override point).
    pub log_filter: String,
    /// Emit JSON log lines instead of compact human text.
    pub json_logs: bool,
    /// OTLP collector URL (HTTP/protobuf via reqwest). `None` — the
    /// default — keeps the trace pipeline LOCAL: spans still get real W3C
    /// ids (so `RequestContext`/logs/http-client all agree), nothing is
    /// exported (increment 8 plan D7).
    pub otlp_endpoint: Option<String>,
    // Sampling (LLD-08 §5): parent-based always-on is the shipped default;
    // a rate knob is deliberately absent until cardinality is real.
}

impl Default for ObservabilityConfig {
    fn default() -> Self {
        Self {
            service_name: "rust-boot".into(),
            log_filter: "info".into(),
            json_logs: false,
            otlp_endpoint: None,
        }
    }
}
