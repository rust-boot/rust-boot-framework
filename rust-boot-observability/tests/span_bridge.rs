//! Trace-id bridge: the OTel span is the single source of trace/span ids
//! (ADR-0006 §5). Uses `tracing::with_default` + an in-memory exporter, so
//! these tests do NOT touch the process-global subscriber (unlike the
//! pipeline_smoke binary) and can run in parallel.

use std::collections::HashMap;

use opentelemetry::trace::TracerProvider as _;
use opentelemetry_sdk::trace::{InMemorySpanExporter, SdkTracerProvider};
use rust_boot_core::context::ContextCarrier;
use rust_boot_observability::{current_trace_ids, request_span, span_ids, SpanInputs};
use tracing_subscriber::layer::SubscriberExt;

/// A minimal in-memory carrier for W3C extraction — the same core trait
/// web/http-client implement over `HeaderMap` (ADR-0016), proving the
/// bridge needs nothing HTTP-specific.
#[derive(Default)]
struct MapCarrier(HashMap<String, String>);

impl ContextCarrier for MapCarrier {
    fn get(&self, key: &str) -> Option<&str> {
        self.0.get(&key.to_ascii_lowercase()).map(String::as_str)
    }
    fn set(&mut self, key: &str, value: String) {
        self.0.insert(key.to_ascii_lowercase(), value);
    }
}

/// Scoped pipeline + in-memory exporter. Returns the provider **alive** —
/// dropping it would stop the processor — so tests hold it to the end.
fn scoped_pipeline() -> (
    InMemorySpanExporter,
    impl tracing::Subscriber + for<'a> tracing_subscriber::registry::LookupSpan<'a>,
    SdkTracerProvider,
) {
    opentelemetry::global::set_text_map_propagator(
        opentelemetry_sdk::propagation::TraceContextPropagator::new(),
    );
    let exporter = InMemorySpanExporter::default();
    let provider = SdkTracerProvider::builder()
        .with_simple_exporter(exporter.clone())
        .build();
    let tracer = provider.tracer("bridge-test");
    let registry =
        tracing_subscriber::registry().with(tracing_opentelemetry::layer().with_tracer(tracer));
    (exporter, registry, provider)
}

const TRACE: &str = "4bf92f3577b34da6a3ce929d0e0e4736";
const SPAN: &str = "00f067aa0ba902b7";

/// 32 lowercase hex chars → 16 big-endian bytes (matches TraceId::to_bytes).
fn hex16(s: &str) -> [u8; 16] {
    u128::from_str_radix(s, 16).unwrap().to_be_bytes()
}

fn attr(sp: &opentelemetry_sdk::trace::SpanData, key: &str) -> Option<String> {
    sp.attributes
        .iter()
        // Value::as_str renders every variant (strings pass through);
        // these fields are all strings by contract.
        .find(|kv| kv.key.as_str() == key)
        .map(|kv| kv.value.as_str().to_string())
}

/// 16 hex chars → 8 big-endian bytes (matches SpanId::to_bytes).
fn hex8(s: &str) -> [u8; 8] {
    u64::from_str_radix(s, 16).unwrap().to_be_bytes()
}

#[test]
fn inbound_traceparent_continues_the_trace() {
    let (exporter, registry, _provider) = scoped_pipeline();
    tracing::subscriber::with_default(registry, || {
        let mut carrier = MapCarrier::default();
        carrier.set("traceparent", format!("00-{TRACE}-{SPAN}-01"));
        let span = request_span(
            &carrier,
            &SpanInputs {
                method: "GET",
                path: "/checkout",
                service: "svc",
                correlation_id: "corr-1",
            },
        );
        let _g = span.enter();
        let (trace_id, span_id) = current_trace_ids();
        assert_eq!(trace_id.as_deref(), Some(TRACE), "same trace as the caller");
        let sid = span_id.expect("new span id");
        assert_eq!(sid.len(), 16);
        assert_ne!(sid, SPAN, "this service mints its own span id");
    });

    let sp = exporter
        .get_finished_spans()
        .unwrap()
        .into_iter()
        .find(|s| &*s.name == "http_request")
        .expect("exported");
    // the continued trace id is the one the caller sent…
    assert_eq!(sp.span_context.trace_id().to_bytes(), hex16(TRACE));
    // …and its parent is the caller's span.
    assert_eq!(sp.parent_span_id.to_bytes(), hex8(SPAN));
}

#[test]
fn fresh_trace_and_span_fields_when_no_inbound_context() {
    let (exporter, registry, _provider) = scoped_pipeline();
    tracing::subscriber::with_default(registry, || {
        let carrier = MapCarrier::default();
        let span = request_span(
            &carrier,
            &SpanInputs {
                method: "POST",
                path: "/orders",
                service: "orders-svc",
                correlation_id: "corr-42",
            },
        );
        let _g = span.enter();
        let (t, s) = current_trace_ids();
        let t = t.expect("fresh trace id exists");
        assert_eq!(t.len(), 32);
        assert_ne!(t, TRACE);
        assert_eq!(s.unwrap().len(), 16);
    });

    let sp = exporter
        .get_finished_spans()
        .unwrap()
        .into_iter()
        .find(|s| &*s.name == "http_request")
        .expect("exported");
    assert_eq!(attr(&sp, "correlation_id").as_deref(), Some("corr-42"));
    assert_eq!(attr(&sp, "http.method").as_deref(), Some("POST"));
    assert_eq!(attr(&sp, "path").as_deref(), Some("/orders"));
    assert_eq!(attr(&sp, "service").as_deref(), Some("orders-svc"));
    // root span: no remote parent recorded
    assert_eq!(sp.parent_span_id.to_bytes(), [0u8; 8], "root span");
}

#[test]
fn span_ids_and_current_agree_within_scope() {
    let (_exporter, registry, _provider) = scoped_pipeline();
    tracing::subscriber::with_default(registry, || {
        let mut carrier = MapCarrier::default();
        carrier.set("traceparent", format!("00-{TRACE}-{SPAN}-01"));
        let span = request_span(
            &carrier,
            &SpanInputs {
                method: "GET",
                path: "/",
                service: "s",
                correlation_id: "c",
            },
        );
        let _g = span.enter();
        assert_eq!(span_ids(&span), current_trace_ids());
    });
}

#[test]
fn no_otel_layer_yields_no_ids() {
    // A registry with NO otel layer: the bridge must report none, so the
    // web layer (step 3) keeps header-extracted ids — increment-5/6a
    // behaviour preserved when the pipeline is not installed.
    let registry = tracing_subscriber::registry();
    tracing::subscriber::with_default(registry, || {
        assert_eq!(current_trace_ids(), (None, None));
    });
}
