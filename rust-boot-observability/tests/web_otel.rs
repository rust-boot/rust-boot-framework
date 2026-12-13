//! Integration: rust-boot-web's ContextLayer under the `otel` feature,
//! inside a scoped tracing pipeline with an in-memory exporter. This is the
//! plan's D2 proof — the OTel trace id is the ONLY trace-id store: what the
//! handler sees in `RequestContext` is what the exporter exports.

use axum::extract::Request;
use axum::response::Response;
use opentelemetry::trace::TracerProvider as _;
use opentelemetry_sdk::trace::{InMemorySpanExporter, SdkTracerProvider};
use rust_boot_core::context::{current_context, DefaultPropagator};
use rust_boot_web::ContextLayer;
use std::convert::Infallible;
use std::task::{Context as TaskCtx, Poll};
use tower::{Layer, Service, ServiceExt};
use tracing_subscriber::layer::SubscriberExt;

const TRACE: &str = "4bf92f3577b34da6a3ce929d0e0e4736";
const PARENT_SPAN: &str = "00f067aa0ba902b7";

/// Reports the context's trace id as the body, span id + correlation as
/// headers — read purely from the task-local `RequestContext`.
#[derive(Clone)]
struct IdReportingHandler;

impl Service<Request> for IdReportingHandler {
    type Response = Response;
    type Error = Infallible;
    type Future =
        std::pin::Pin<Box<dyn std::future::Future<Output = Result<Response, Infallible>> + Send>>;

    fn poll_ready(&mut self, _: &mut TaskCtx<'_>) -> Poll<Result<(), Infallible>> {
        Poll::Ready(Ok(()))
    }

    fn call(&mut self, _req: Request) -> Self::Future {
        Box::pin(async {
            let ctx = current_context().expect("task-local set by ContextLayer");
            Ok(Response::builder()
                .status(200)
                .header(
                    "x-test-span-id",
                    ctx.span_id().unwrap_or("<none>").to_owned(),
                )
                .header("x-test-correlation", ctx.correlation_id().to_owned())
                .body(axum::body::Body::from(
                    ctx.trace_id().unwrap_or("<none>").to_owned(),
                ))
                .unwrap())
        })
    }
}

fn hex8(s: &str) -> [u8; 8] {
    u64::from_str_radix(s, 16).unwrap().to_be_bytes()
}
fn hex16(s: &str) -> [u8; 16] {
    u128::from_str_radix(s, 16).unwrap().to_be_bytes()
}

#[test]
fn context_layer_spans_and_bridges_ids() {
    // recorder first (install-once per binary; a re-install is tolerated and
    // returns Err we ignore).
    let scrape = metrics_exporter_prometheus::PrometheusBuilder::new()
        .install_recorder()
        .ok();

    opentelemetry::global::set_text_map_propagator(
        opentelemetry_sdk::propagation::TraceContextPropagator::new(),
    );
    let exporter = InMemorySpanExporter::default();
    let provider = SdkTracerProvider::builder()
        .with_simple_exporter(exporter.clone())
        .build();
    let tracer = provider.tracer("web-otel-test");
    let registry =
        tracing_subscriber::registry().with(tracing_opentelemetry::layer().with_tracer(tracer));

    let svc = ContextLayer::new(DefaultPropagator::new())
        .with_service("web-otel-svc")
        .layer(IdReportingHandler);

    let mut req = Request::builder()
        .method("GET")
        .uri("/checkout")
        .body(axum::body::Body::empty())
        .unwrap();
    req.headers_mut().insert(
        axum::http::HeaderName::from_static("x-correlation-id"),
        axum::http::HeaderValue::from_static("corr-bridge-7"),
    );
    req.headers_mut().insert(
        axum::http::HeaderName::from_static("traceparent"),
        axum::http::HeaderValue::from_str(&format!("00-{TRACE}-{PARENT_SPAN}-01")).unwrap(),
    );

    // A current-thread runtime inside the scoped dispatcher keeps the
    // thread-local subscriber active while the instrumented future polls.
    let (status, span_id_hdr, corr_hdr, body) = tracing::subscriber::with_default(registry, || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        rt.block_on(async move {
            let resp = svc.oneshot(req).await.unwrap();
            let status = resp.status();
            let span_id = resp
                .headers()
                .get("x-test-span-id")
                .unwrap()
                .to_str()
                .unwrap()
                .to_owned();
            let corr = resp
                .headers()
                .get("x-test-correlation")
                .unwrap()
                .to_str()
                .unwrap()
                .to_owned();
            let body = http_body_util::BodyExt::collect(resp.into_body())
                .await
                .unwrap()
                .to_bytes()
                .to_vec();
            (status, span_id, corr, body)
        })
    });

    // D2: the handler's context trace id IS the OTel trace (continued from
    // the inbound traceparent), and the span id is this hop's own.
    assert_eq!(
        String::from_utf8(body).unwrap(),
        TRACE,
        "trace id from the active span"
    );
    assert_ne!(
        span_id_hdr, PARENT_SPAN,
        "new span id minted for this service"
    );
    assert_eq!(span_id_hdr.len(), 16);
    assert_eq!(corr_hdr, "corr-bridge-7");
    assert!(status.is_success());

    // The exported span carries the contract fields and the remote parent.
    let finished = exporter.get_finished_spans().unwrap();
    let sp = finished
        .iter()
        .find(|s| &*s.name == "http_request")
        .expect("request span exported");
    assert_eq!(sp.span_context.trace_id().to_bytes(), hex16(TRACE));
    assert_eq!(sp.parent_span_id.to_bytes(), hex8(PARENT_SPAN));
    let attrs: Vec<(String, String)> = sp
        .attributes
        .iter()
        .map(|kv| (kv.key.as_str().to_owned(), kv.value.as_str().to_string()))
        .collect();
    let has = |k: &str, v: &str| attrs.iter().any(|(ak, av)| ak == k && av == v);
    assert!(has("correlation_id", "corr-bridge-7"), "{attrs:?}");
    assert!(has("service", "web-otel-svc"), "{attrs:?}");
    assert!(has("http.method", "GET"), "{attrs:?}");
    assert!(has("path", "/checkout"), "{attrs:?}");

    // Metrics facade recorded through the installed Prometheus recorder.
    if let Some(handle) = scrape {
        let text = handle.render();
        assert!(
            text.contains("http_requests_total"),
            "counter recorded: {text}"
        );
    }

    drop(provider);
}
