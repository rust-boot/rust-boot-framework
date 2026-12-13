//! The canonical request span + the trace-id bridge (LLD-08 §1,
//! increment 8 plan D1/D3).

use opentelemetry::propagation::Extractor;
use opentelemetry::trace::TraceContextExt;
use rust_boot_core::context::ContextCarrier;
use tracing::Span;
use tracing_opentelemetry::OpenTelemetrySpanExt;

/// What the span-field contract needs beyond the headers (LLD-08 §1,
/// ADR-0006 §5). `trace_id`/`span_id` are NOT inputs — they come from the
/// OTel span itself once created (never a parallel store).
pub struct SpanInputs<'a> {
    /// Request method (`GET`, `POST`, …).
    pub method: &'a str,
    /// Request URI path.
    pub path: &'a str,
    /// Configured service name (`observability.service-name`).
    pub service: &'a str,
    /// Resolved correlation id from the `RequestContext` (ADR-0012).
    pub correlation_id: &'a str,
}

/// Core-carrier → opentelemetry `Extractor` (D3: the propagation contract
/// is reused, not duplicated — no `http` dependency reaches here).
struct CarrierExtractor<'a>(&'a dyn ContextCarrier);

impl Extractor for CarrierExtractor<'_> {
    fn get(&self, key: &str) -> Option<&str> {
        self.0.get(key)
    }
    // ContextCarrier exposes no key enumeration; the W3C propagator only
    // ever asks for `traceparent`/`tracestate` by name.
    fn keys(&self) -> Vec<&str> {
        Vec::new()
    }
}

/// Create the canonical `http_request` span (the span-field contract) and
/// continue the inbound W3C trace: the parent `SpanContext` is extracted
/// from the request headers through the carrier, so an inbound
/// `traceparent` chains this service's spans under the caller's trace.
///
/// The span's ids exist only once the OTel layer adopts it, so callers
/// read them back with [`current_trace_ids`] inside the instrumented
/// scope (that's the step-3 web-layer bridge), not from the returned
/// handle before entry.
pub fn request_span(carrier: &dyn ContextCarrier, inputs: &SpanInputs<'_>) -> Span {
    let span = tracing::info_span!(
        "http_request",
        correlation_id = %inputs.correlation_id,
        trace_id = tracing::field::Empty,
        span_id = tracing::field::Empty,
        http.method = %inputs.method,
        path = %inputs.path,
        service = %inputs.service,
    );
    let cx = opentelemetry::global::get_text_map_propagator(|propagator| {
        propagator.extract(&CarrierExtractor(carrier))
    });
    // Best-effort parenting (0.34 returns Err only for an already-entered
    // span — ours has not been entered at construction time).
    let _ = span.set_parent(cx);
    span
}

/// The active span's W3C ids as lowercase hex — the bridge into
/// `RequestContext::with_trace_ids` (ADR-0006 §5). `(None, None)` when no
/// OTel context is attached (no tracing-opentelemetry layer installed, or
/// the pipeline never `init`ed): callers then keep the header-extracted
/// ids, which is the increment-5/6a behaviour.
pub fn current_trace_ids() -> (Option<String>, Option<String>) {
    ids_of(&Span::current())
}

/// Same as [`current_trace_ids`] but for an explicit span handle.
pub fn span_ids(span: &Span) -> (Option<String>, Option<String>) {
    ids_of(span)
}

fn ids_of(span: &Span) -> (Option<String>, Option<String>) {
    let cx = span.context();
    let span_ref = cx.span();
    let sc = span_ref.span_context();
    if !sc.is_valid() {
        return (None, None);
    }
    (
        Some(hex_lower(&sc.trace_id().to_bytes())),
        Some(hex_lower(&sc.span_id().to_bytes())),
    )
}

fn hex_lower(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push_str(&format!("{b:02x}"));
    }
    s
}
