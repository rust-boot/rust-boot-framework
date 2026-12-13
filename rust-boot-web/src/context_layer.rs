//! Correlation + (feature `otel`) tracing `ContextLayer` (ADR-0006 §4;
//! LLD-03 §4, increment 8 plan D1/D2/D4).
//!
//! Per request: extract a [`RequestContext`] from the incoming headers
//! through the HTTP [`HeaderMapCarrier`] (core stays protocol-agnostic,
//! ADR-0016) — resolving/minting the correlation id per ADR-0012 — run the
//! inner service **inside** [`with_context`], and echo the id when the
//! policy says so.
//!
//! With the `otel` feature additionally:
//! - a canonical `http_request` span is opened around the request
//!   ([`rust_boot_observability::request_span`], continuing any inbound
//!   W3C `traceparent`), and the handler future is `.instrument(span)`ed;
//! - the **active span's** trace/span ids are written back into the
//!   [`RequestContext`] ([`with_trace_ids`]) inside that scope — the OTel
//!   trace is the only trace-id store (ADR-0006 §5), and downstream
//!   injection (`BootHttpClient`) reads them as authoritative (plan D2).
//!   Without an installed OTel pipeline, ids come back as `None` and the
//!   header-extracted values stand (increment 5/6a behaviour).
//!
//! Metrics are recorded unconditionally through the `metrics` **facade**
//! (`http_requests_total{method,status}`, `http_request_duration_seconds
//! {method}`): a no-op until a recorder is installed
//! ([`rust_boot_observability::init`]). Raw request paths are deliberately
//! NOT labels — unbounded cardinality; templated route labels arrive with
//! actuator route introspection (increment 10).
//!
//! Deferred: `AuthLayer` tower middleware (never specced beyond a stack
//! mention — Increment 9 shipped the extractor model per HLD-01 N5; the
//! `authorization` → `SecurityContext` population itself already runs via
//! the propagator's `extract`, and `rust-boot-security`'s `RequireAuth` /
//! `CurrentUser` are the typed consumers of it). A tower `AuthLayer` and
//! authorization *decisions* remain out of scope (HLD-01 N5).
//!
//! [`with_trace_ids`]: rust_boot_core::RequestContext::with_trace_ids

use std::convert::Infallible;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context as TaskCtx, Poll};
use std::time::Instant;

use axum::extract::Request;
use axum::http::{HeaderName, HeaderValue};
use axum::response::{IntoResponse, Response};
use rust_boot_core::context::{
    with_context, ContextPropagator, DefaultPropagator, RequestContext, CORRELATION_HEADER,
};
use tower::{Layer, Service};
#[cfg(feature = "otel")]
use tracing::Instrument;

use crate::carrier::HeaderMapCarrier;
use crate::error::AppError;

/// A `tower::Layer` that establishes the per-request [`RequestContext`] task
/// local around the wrapped router (and, with `otel`, its request span).
#[derive(Clone)]
pub struct ContextLayer {
    propagator: DefaultPropagator,
    #[cfg(feature = "otel")]
    service: Arc<String>,
}

impl ContextLayer {
    /// Build a layer from a propagation policy (ADR-0012 defaults recommended).
    pub fn new(propagator: DefaultPropagator) -> Self {
        Self {
            propagator,
            #[cfg(feature = "otel")]
            service: Arc::new("rust-boot".into()),
        }
    }

    /// The `service` span-field value (LLD-08 §1 contract) — normally fed
    /// from `observability.service-name` by `build_root_router`.
    #[cfg(feature = "otel")]
    pub fn with_service(mut self, name: impl Into<String>) -> Self {
        self.service = Arc::new(name.into());
        self
    }
}

impl<S> Layer<S> for ContextLayer {
    type Service = ContextService<S>;

    fn layer(&self, inner: S) -> Self::Service {
        ContextService {
            inner,
            propagator: self.propagator.clone(),
            #[cfg(feature = "otel")]
            service: Arc::clone(&self.service),
        }
    }
}

/// The [`Service`] produced by [`ContextLayer`].
#[derive(Clone)]
pub struct ContextService<S> {
    inner: S,
    propagator: DefaultPropagator,
    #[cfg(feature = "otel")]
    service: Arc<String>,
}

impl<S> Service<Request> for ContextService<S>
where
    S: Service<Request, Response = Response, Error = Infallible> + Clone + Send + 'static,
    S::Future: Send + 'static,
{
    type Response = Response;
    type Error = Infallible;
    type Future =
        Pin<Box<dyn Future<Output = Result<Self::Response, Self::Error>> + Send + 'static>>;

    fn poll_ready(&mut self, cx: &mut TaskCtx<'_>) -> Poll<Result<(), Self::Error>> {
        self.inner.poll_ready(cx)
    }

    fn call(&mut self, req: Request) -> Self::Future {
        let propagator = self.propagator.clone();
        // Clone-on-call: take a ready inner for this request and leave a clone
        // behind in `self` (the classic tower middleware pattern).
        let mut inner = self.inner.clone();
        std::mem::swap(&mut self.inner, &mut inner);

        // Header-derived inputs read synchronously (the request moves below).
        let method = req.method().to_string();
        let started = Instant::now();

        let context: RequestContext = match propagator.extract(&HeaderMapCarrier(req.headers())) {
            Ok(ctx) => ctx,
            // With defaults this is effectively infallible (a correlation
            // id is minted). Surface a real failure as 500, not a panic.
            Err(err) => {
                return Box::pin(async move {
                    Ok(
                        AppError::Internal(anyhow::anyhow!("context extraction failed: {err}"))
                            .into_response(),
                    )
                })
            }
        };

        let echo = propagator.policy.correlation.enabled && propagator.policy.correlation.echo;
        let correlation_id = context.correlation_id().to_string();

        // --- otel: open the canonical request span BEFORE the future (its
        //     parent extraction borrows the still-available headers) ---
        #[cfg(feature = "otel")]
        let span = {
            let service = Arc::clone(&self.service);
            let path = req.uri().path().to_owned();
            rust_boot_observability::request_span(
                &HeaderMapCarrier(req.headers()),
                &rust_boot_observability::SpanInputs {
                    method: &method,
                    path: &path,
                    service: &service,
                    correlation_id: &correlation_id,
                },
            )
        };

        let core = async move {
            // Inside the instrumented scope, the active OTel span owns the
            // ids; record them onto the span (LLD-08 §1 contract fields)
            // and into the context. `(None, None)` means "no OTel pipeline
            // installed" — the header-extracted context ids stand
            // (increment 5/6a behaviour), and the span fields stay empty.
            #[cfg(feature = "otel")]
            let context = {
                let ids = rust_boot_observability::current_trace_ids();
                let span = tracing::Span::current();
                if let Some(t) = ids.0.as_deref() {
                    span.record("trace_id", t);
                }
                if let Some(s) = ids.1.as_deref() {
                    span.record("span_id", s);
                }
                match ids {
                    (Some(trace_id), Some(span_id)) => {
                        context.with_trace_ids(Some(trace_id), Some(span_id))
                    }
                    _ => context,
                }
            };

            // 1. Run the inner service inside the task-local scope. The
            //    inner yields `Result<Response, Infallible>`.
            let result = with_context(Arc::new(context), inner.call(req)).await;
            let mut response = match result {
                Ok(r) => r,
                Err(e) => match e {},
            };

            // 2. Metrics via the facade (D4; no-op without a recorder).
            //    Deliberately method/status only — see module docs.
            //    Status is the class ("2xx"/"4xx"/"5xx"), the Prometheus
            //    convention, keeping label cardinality bounded.
            let status_class = format!("{}xx", response.status().as_u16() / 100);
            metrics::counter!(
                "http_requests_total",
                "method" => method.clone(),
                "status" => status_class.clone(),
            )
            .increment(1);
            metrics::histogram!(
                "http_request_duration_seconds",
                "method" => method.clone(),
            )
            .record(started.elapsed().as_secs_f64());

            // 3. Optional echo (ADR-0012). HeaderName::from_static is a known
            //    valid name; only the value conversion can fail.
            if echo {
                if let Ok(value) = HeaderValue::from_str(&correlation_id) {
                    response
                        .headers_mut()
                        .insert(HeaderName::from_static(CORRELATION_HEADER), value);
                }
            }
            Ok(response)
        };

        #[cfg(feature = "otel")]
        let core = core.instrument(span);

        Box::pin(core)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_boot_core::context::current_context;

    // A minimal inner service that reports whatever correlation id it observed
    // through the task-local — proving the scope wraps the inner call.
    #[derive(Clone)]
    struct EchoInner;

    impl Service<Request> for EchoInner {
        type Response = Response;
        type Error = Infallible;
        type Future = Pin<Box<dyn Future<Output = Result<Response, Infallible>> + Send>>;

        fn poll_ready(&mut self, _: &mut TaskCtx<'_>) -> Poll<Result<(), Infallible>> {
            Poll::Ready(Ok(()))
        }

        fn call(&mut self, _req: Request) -> Self::Future {
            Box::pin(async {
                let seen = current_context()
                    .map(|c| c.correlation_id().to_string())
                    .unwrap_or_else(|| "none".into());
                Ok(Response::builder()
                    .status(200)
                    .header("x-inner-saw", seen.clone())
                    .body(axum::body::Body::from(seen))
                    .unwrap())
            })
        }
    }

    #[tokio::test]
    async fn extracts_propagates_and_echoes_correlation() {
        let svc = ContextLayer::new(DefaultPropagator::new()).layer(EchoInner);
        let req = Request::builder()
            .uri("/")
            .header(CORRELATION_HEADER, "abc-123")
            .body(axum::body::Body::empty())
            .unwrap();

        let resp = tower::ServiceExt::oneshot(svc, req).await.unwrap();
        // inner saw the propagated context via the task-local
        assert_eq!(resp.headers()["x-inner-saw"], "abc-123");
        // and it was echoed back on the response
        assert_eq!(resp.headers()[CORRELATION_HEADER], "abc-123");
    }

    #[tokio::test]
    async fn mints_correlation_id_when_absent() {
        let svc = ContextLayer::new(DefaultPropagator::new()).layer(EchoInner);
        let req = Request::builder()
            .uri("/")
            .body(axum::body::Body::empty())
            .unwrap();

        let resp = tower::ServiceExt::oneshot(svc, req).await.unwrap();
        // a UUID (36 chars) is minted, not empty / "none"
        let echoed = resp.headers()[CORRELATION_HEADER].to_str().unwrap();
        assert_eq!(echoed.len(), 36, "expected generated uuid, got {echoed:?}");
        assert_ne!(resp.headers()["x-inner-saw"], "none");
    }

    #[tokio::test]
    async fn echo_disabled_omits_response_header() {
        // ADR-0012: `correlation.echo = false` still propagates the id inward,
        // but does not write it back on the response.
        let policy = rust_boot_core::context::PropagationPolicy {
            correlation: rust_boot_core::context::CorrelationPolicy {
                echo: false,
                ..Default::default()
            },
            ..Default::default()
        };
        let svc = ContextLayer::new(DefaultPropagator::with_policy(policy)).layer(EchoInner);
        let req = Request::builder()
            .uri("/")
            .header(CORRELATION_HEADER, "abc-123")
            .body(axum::body::Body::empty())
            .unwrap();

        let resp = tower::ServiceExt::oneshot(svc, req).await.unwrap();
        // inner still sees the context (inward propagation unaffected by echo)
        assert_eq!(resp.headers()["x-inner-saw"], "abc-123");
        // …but no echo header on the response
        assert!(resp.headers().get(CORRELATION_HEADER).is_none());
    }

    #[tokio::test]
    #[cfg(feature = "otel")]
    async fn otel_bridge_puts_active_span_ids_into_the_context() {
        // With the feature ON but NO pipeline installed, current_trace_ids
        // yields None and header-extracted ids stand (plan D1 fallback).
        async fn report_trace(_req: Request) -> Result<Response, Infallible> {
            let ctx = current_context().expect("in scope");
            Ok(Response::new(axum::body::Body::from(
                ctx.trace_id().unwrap_or("none").to_owned(),
            )))
        }

        #[derive(Clone)]
        struct H;
        impl Service<Request> for H {
            type Response = Response;
            type Error = Infallible;
            type Future = Pin<Box<dyn Future<Output = Result<Response, Infallible>> + Send>>;
            fn poll_ready(&mut self, _: &mut TaskCtx<'_>) -> Poll<Result<(), Infallible>> {
                Poll::Ready(Ok(()))
            }
            fn call(&mut self, req: Request) -> Self::Future {
                Box::pin(report_trace(req))
            }
        }

        let svc = ContextLayer::new(DefaultPropagator::new())
            .with_service("t")
            .layer(H);
        let trace = "4bf92f3577b34da6a3ce929d0e0e4736";
        let span = "00f067aa0ba902b7";
        let mut req = Request::builder()
            .uri("/")
            .body(axum::body::Body::empty())
            .unwrap();
        req.headers_mut().insert(
            HeaderName::from_static("traceparent"),
            HeaderValue::from_str(&format!("00-{trace}-{span}-01")).unwrap(),
        );
        let resp = tower::ServiceExt::oneshot(svc, req).await.unwrap();
        let body = http_body_util::BodyExt::collect(resp.into_body())
            .await
            .unwrap()
            .to_bytes();
        let seen_trace = String::from_utf8(body.to_vec()).unwrap();
        assert_eq!(
            seen_trace, trace,
            "header-extracted ids stand without a pipeline"
        );
    }

    #[test]
    fn default_request_context_has_nonempty_correlation() {
        let ctx = RequestContext::builder().build();
        assert!(!ctx.correlation_id().is_empty());
    }
}
