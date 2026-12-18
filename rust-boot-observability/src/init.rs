//! Subscriber stack assembly (LLD-08 §1, increment 8 plan D5/D7).

use opentelemetry_sdk::trace::SdkTracerProvider;
use thiserror::Error;
use tracing_subscriber::layer::{Layer, SubscriberExt};
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::EnvFilter;

use crate::config::{LogFormat, ObservabilityConfig};
use crate::format::{PatternError, PatternFormat};
use crate::metrics::install_recorder;

/// Pipeline installation failure.
#[derive(Debug, Error)]
pub enum ObservabilityError {
    /// A global subscriber is already installed (this is install-once;
    /// the process keeps its first pipeline).
    #[error("a tracing subscriber is already installed")]
    AlreadyInstalled,
    /// The OTLP exporter could not be constructed.
    #[error("otlp exporter: {0}")]
    Otlp(String),
    /// `observability.log-pattern` is malformed or names an unknown token
    /// (ADR-0021: a startup error, never a silently dropped segment).
    #[error("bad log pattern: {0}")]
    BadPattern(#[from] PatternError),
}

/// Handle returned by [`init`]: shuts down the SDK provider (flushing
/// batched spans) when dropped — the conventional place is end of `main`.
pub struct ObservabilityGuard {
    provider: SdkTracerProvider,
}

impl ObservabilityGuard {
    /// Flush + stop the tracer provider explicitly.
    pub fn shutdown(self) -> Result<(), ObservabilityError> {
        self.provider
            .shutdown()
            .map_err(|e| ObservabilityError::Otlp(e.to_string()))
    }
}

impl Drop for ObservabilityGuard {
    fn drop(&mut self) {
        // Best-effort flush at scope/process end; errors here cannot be
        // surfaced from Drop (and the batch worker retries internally).
        let _ = self.provider.force_flush();
    }
}

/// Build the SDK provider: OTLP/HTTP batch export when an endpoint is
/// configured, otherwise a local-only provider (spans still get real W3C
/// ids — plan D7). Public for embedders that want to assemble the layer
/// stack themselves (and for the OTLP-construction test without a
/// collector).
pub fn build_provider(
    config: &ObservabilityConfig,
) -> Result<SdkTracerProvider, ObservabilityError> {
    use opentelemetry_otlp::WithExportConfig;
    let mut builder = SdkTracerProvider::builder();
    if let Some(endpoint) = &config.otlp_endpoint {
        let exporter = opentelemetry_otlp::SpanExporter::builder()
            .with_http()
            .with_endpoint(endpoint.clone())
            .build()
            .map_err(|e| ObservabilityError::Otlp(e.to_string()))?;
        builder = builder.with_batch_exporter(exporter);
    }
    Ok(builder.build())
}

/// Install the process-global pipeline from an [`ObservabilityConfig`].
pub fn init(config: &ObservabilityConfig) -> Result<ObservabilityGuard, ObservabilityError> {
    let provider = build_provider(config)?;
    init_with(config, provider)
}

/// Test/embedder seam: install with a pre-built provider (e.g. an
/// in-memory exporter pipeline asserted by the tests in `tests/`).
pub fn init_with(
    config: &ObservabilityConfig,
    provider: SdkTracerProvider,
) -> Result<ObservabilityGuard, ObservabilityError> {
    use opentelemetry::trace::TracerProvider as _; // .tracer() comes from the trait
    install_recorder();

    // W3C traceparent propagation as the global default (HLD-04 §5, ADR-0012:
    // trace ids come from the OTel trace — this is what makes the
    // tracing-opentelemetry layer continue remote parents).
    opentelemetry::global::set_text_map_propagator(
        opentelemetry_sdk::propagation::TraceContextPropagator::new(),
    );

    // RUST_LOG wins over the config filter (conventional override point).
    let filter = EnvFilter::try_from_env("RUST_LOG")
        .or_else(|_| EnvFilter::try_new(&config.log_filter))
        .unwrap_or_else(|_| EnvFilter::new("info"));

    // ADR-0021: the line shape is configuration. `json_logs` remains a
    // back-compat alias; an explicit `log_format` wins (`resolved_log_format`).
    let fmt: Box<dyn Layer<tracing_subscriber::Registry> + Send + Sync> = match config
        .resolved_log_format()
    {
        LogFormat::Json => Box::new(tracing_subscriber::fmt::layer().json().with_filter(filter)),
        LogFormat::Compact => Box::new(
            tracing_subscriber::fmt::layer()
                .compact()
                .with_filter(filter),
        ),
        LogFormat::Pretty => Box::new(
            tracing_subscriber::fmt::layer()
                .pretty()
                .with_filter(filter),
        ),
        LogFormat::Pattern => {
            // Parse-once at init; unknown tokens fail here, before the
            // subscriber is installed. JsonFields stores span fields as a
            // JSON object (merging `span.record`), which `%X{field}` reads.
            let format = PatternFormat::parse(&config.log_pattern)?;
            Box::new(
                tracing_subscriber::fmt::layer()
                    .event_format(format)
                    .fmt_fields(tracing_subscriber::fmt::format::JsonFields::new())
                    .with_filter(filter),
            )
        }
        LogFormat::Full => Box::new(tracing_subscriber::fmt::layer().with_filter(filter)),
    };

    let tracer = provider.tracer(config.service_name.clone());
    let otel = tracing_opentelemetry::layer().with_tracer(tracer);

    tracing_subscriber::registry()
        .with(fmt)
        .with(otel)
        .try_init()
        .map_err(|_| ObservabilityError::AlreadyInstalled)?;

    Ok(ObservabilityGuard { provider })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_defaults_match_plan() {
        let c = ObservabilityConfig::default();
        assert_eq!(c.service_name, "rust-boot");
        assert_eq!(c.log_filter, "info");
        assert!(!c.json_logs);
        assert!(c.otlp_endpoint.is_none(), "export off unless configured");
        assert_eq!(
            c.resolved_log_format(),
            LogFormat::Full,
            "full is the default"
        );
        assert_eq!(c.log_pattern, crate::config::DEFAULT_LOG_PATTERN);
    }

    #[test]
    fn config_binds_kebab_and_absent_section() {
        let c: ObservabilityConfig =
            serde_json::from_str(r#"{"service-name":"svc-a","json-logs":true}"#).unwrap();
        assert_eq!(c.service_name, "svc-a");
        assert!(c.json_logs);
        assert_eq!(
            c.resolved_log_format(),
            LogFormat::Json,
            "json_logs stays a back-compat alias"
        );
        let c = serde_json::from_str("{}").unwrap();
        let _: ObservabilityConfig = c;
    }

    #[test]
    fn config_binds_log_format_and_pattern() {
        let c: ObservabilityConfig =
            serde_json::from_str(r#"{"log-format":"pattern","log-pattern":"%m%n"}"#).unwrap();
        assert_eq!(c.log_format, Some(LogFormat::Pattern));
        assert_eq!(c.resolved_log_format(), LogFormat::Pattern);
        assert_eq!(c.log_pattern, "%m%n");

        // An explicit log_format wins over the legacy alias.
        let c: ObservabilityConfig =
            serde_json::from_str(r#"{"json-logs":true,"log-format":"compact"}"#).unwrap();
        assert_eq!(c.resolved_log_format(), LogFormat::Compact);

        // Strict section: a misspelled key is a startup error.
        let err = serde_json::from_str::<ObservabilityConfig>(r#"{"log-formatt":"json"}"#)
            .expect_err("unknown keys abort startup");
        assert!(err.to_string().contains("unknown field"), "{err}");
    }
}
