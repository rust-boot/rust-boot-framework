//! The `observability.*` config subtree (LLD-08 §5, shape resolved here;
//! ADR-0021 adds the log line format).

/// Log line shape for the fmt layer (ADR-0021). `Full` is the default, so
/// existing apps are unchanged; `Pattern` renders `log_pattern`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum LogFormat {
    /// `tracing-subscriber`'s default human format.
    #[default]
    Full,
    /// Single-line, abbreviated human format.
    Compact,
    /// Multi-line development format.
    Pretty,
    /// Structured JSON (the machine-readable option).
    Json,
    /// Config-driven line shape from [`ObservabilityConfig::log_pattern`].
    Pattern,
}

/// Default pattern: ISO8601 timestamp, 5-wide level, target, message, newline.
pub const DEFAULT_LOG_PATTERN: &str = "%d{ISO8601} %-5p %t - %m%n";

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
    ///
    /// Back-compat alias for `log_format: json`: when `log_format` is set it
    /// wins, otherwise `json_logs: true` selects [`LogFormat::Json`].
    pub json_logs: bool,
    /// OTLP collector URL (HTTP/protobuf via reqwest). `None` — the
    /// default — keeps the trace pipeline LOCAL: spans still get real W3C
    /// ids (so `RequestContext`/logs/http-client all agree), nothing is
    /// exported (increment 8 plan D7).
    pub otlp_endpoint: Option<String>,
    /// Log line shape (ADR-0021). `None` keeps the legacy behaviour:
    /// `full`, or `json` when [`Self::json_logs`] is set.
    pub log_format: Option<LogFormat>,
    /// log4j-subset pattern used when `log_format = pattern` (ADR-0021;
    /// see [`crate::PatternFormat`] for the supported tokens).
    pub log_pattern: String,
    // Sampling (LLD-08 §5): parent-based always-on is the shipped default;
    // a rate knob is deliberately absent until cardinality is real.
}

impl ObservabilityConfig {
    /// The fmt format to install, resolving the `json_logs` back-compat
    /// alias: an explicit `log_format` always wins.
    pub fn resolved_log_format(&self) -> LogFormat {
        self.log_format.unwrap_or(if self.json_logs {
            LogFormat::Json
        } else {
            LogFormat::Full
        })
    }
}

impl Default for ObservabilityConfig {
    fn default() -> Self {
        Self {
            service_name: "rust-boot".into(),
            log_filter: "info".into(),
            json_logs: false,
            otlp_endpoint: None,
            log_format: None,
            log_pattern: DEFAULT_LOG_PATTERN.into(),
        }
    }
}
