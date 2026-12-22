//! Incoming request deadline (`server.request-timeout-ms`, ADR-0025).
//!
//! The layer bounds the whole inbound request (body extraction, extractors,
//! handler) by dropping the inner future when the deadline expires. Dropping
//! it also cancels in-flight downstream calls (reqwest requests are futures),
//! so timed-out work stops instead of being orphaned.
//!
//! Deliberately **not** here: hyper's connection-level read/idle timeouts
//! (`axum::serve` does not expose them), and bounding a streamed response
//! body (the deadline covers the response future, not the stream).

use std::convert::Infallible;
use std::future::Future;
use std::pin::Pin;
use std::task::{Context as TaskContext, Poll};
use std::time::Duration;

use axum::body::Body;
use axum::http::Request;
use axum::response::{IntoResponse, Response};
use rust_boot_core::Config;
use tower::{Layer, Service};

use crate::error::{AppError, WebError};

/// Config section owned by this module.
pub const CONFIG_PREFIX: &str = "server";

/// The `server.*` config subtree. Not strict: `server` is a shared namespace
/// (other server-wide keys may appear), and the only field here is the
/// request deadline.
#[derive(Debug, Clone, Default, serde::Deserialize)]
#[serde(default)]
pub struct ServerConfig {
    /// Inbound request deadline in milliseconds. Absent or `0` = no deadline.
    #[serde(alias = "request-timeout-ms")]
    pub request_timeout_ms: Option<u64>,
}

impl ServerConfig {
    /// Bind `server.*` from the merged config (absent section ⇒ defaults).
    /// A malformed value is a startup error, never a request-time panic.
    pub fn from_config(config: &Config) -> Result<Self, WebError> {
        config
            .extract_prefix(CONFIG_PREFIX)
            .map_err(|e| WebError::InvalidConfig {
                section: CONFIG_PREFIX,
                message: e.to_string(),
            })
    }

    /// The effective deadline: `None` when absent or `0` (ADR-0025: opt-in).
    #[must_use]
    pub fn request_timeout(&self) -> Option<Duration> {
        self.request_timeout_ms
            .filter(|ms| *ms > 0)
            .map(Duration::from_millis)
    }
}

/// [`tower::Layer`] installing the inbound deadline.
#[derive(Clone, Copy, Debug)]
pub struct RequestTimeoutLayer {
    timeout: Duration,
}

impl RequestTimeoutLayer {
    #[must_use]
    pub fn new(timeout: Duration) -> Self {
        Self { timeout }
    }
}

impl<S> Layer<S> for RequestTimeoutLayer {
    type Service = RequestTimeoutService<S>;

    fn layer(&self, inner: S) -> Self::Service {
        RequestTimeoutService {
            inner,
            timeout: self.timeout,
        }
    }
}

/// The service enforcing the deadline over an infallible inner service
/// (axum's router). Clone-on-call, exactly like `ProblemService`/`ContextService`.
#[derive(Clone, Debug)]
pub struct RequestTimeoutService<S> {
    inner: S,
    timeout: Duration,
}

impl<S> Service<Request<Body>> for RequestTimeoutService<S>
where
    S: Service<Request<Body>, Response = Response, Error = Infallible> + Clone + Send + 'static,
    S::Future: Send + 'static,
{
    type Response = Response;
    type Error = Infallible;
    type Future = Pin<Box<dyn Future<Output = Result<Response, Infallible>> + Send + 'static>>;

    fn poll_ready(&mut self, cx: &mut TaskContext<'_>) -> Poll<Result<(), Self::Error>> {
        self.inner.poll_ready(cx)
    }

    fn call(&mut self, req: Request<Body>) -> Self::Future {
        // Take a ready inner for this request and leave a clone behind.
        let mut inner = self.inner.clone();
        std::mem::swap(&mut self.inner, &mut inner);
        let timeout = self.timeout;
        Box::pin(async move {
            let method = req.method().clone();
            let path = req.uri().path().to_owned();
            match tokio::time::timeout(timeout, inner.call(req)).await {
                Ok(response) => response,
                Err(_) => {
                    tracing::warn!(
                        method = %method,
                        path = %path,
                        timeout_ms = u64::try_from(timeout.as_millis()).unwrap_or(u64::MAX),
                        "incoming request timed out"
                    );
                    Ok(AppError::Timeout.into_response())
                }
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use axum::http::{header, StatusCode};
    use axum::routing::get;
    use axum::Router;
    use tower::ServiceExt;

    use super::*;
    use crate::error::PROBLEM_JSON;

    async fn slow() -> &'static str {
        tokio::time::sleep(Duration::from_millis(200)).await;
        "slow"
    }

    async fn fast() -> &'static str {
        "fast"
    }

    fn layered(timeout: Duration) -> Router {
        Router::new()
            .route("/slow", get(slow))
            .route("/fast", get(fast))
            .layer(RequestTimeoutLayer::new(timeout))
    }

    #[tokio::test]
    async fn slow_request_returns_504_problem_json() {
        let start = std::time::Instant::now();
        let resp = layered(Duration::from_millis(20))
            .oneshot(Request::builder().uri("/slow").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::GATEWAY_TIMEOUT);
        assert_eq!(
            resp.headers()
                .get(header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok()),
            Some(PROBLEM_JSON)
        );
        // The 200 ms handler future was dropped at the deadline, not awaited:
        // that drop is what also cancels in-flight downstream calls.
        assert!(
            start.elapsed() < Duration::from_millis(150),
            "handler must be cancelled, not awaited: {:?}",
            start.elapsed()
        );
    }

    #[tokio::test]
    async fn timeout_response_keeps_the_correlation_echo() {
        use rust_boot_core::context::{DefaultPropagator, CORRELATION_HEADER};

        use crate::context_layer::ContextLayer;

        // Same nesting as build_root_router: ContextLayer outside the
        // deadline, so the 504 still carries the correlation echo.
        let app = Router::new().route("/slow", get(slow));
        let app = RequestTimeoutLayer::new(Duration::from_millis(20)).layer(app);
        let app = ContextLayer::new(DefaultPropagator::default()).layer(app);
        let resp = app
            .oneshot(Request::builder().uri("/slow").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::GATEWAY_TIMEOUT);
        assert!(
            resp.headers().get(CORRELATION_HEADER).is_some(),
            "ContextLayer must be outside the deadline so the echo survives"
        );
    }

    #[tokio::test]
    async fn fast_request_passes_through() {
        let resp = layered(Duration::from_millis(500))
            .oneshot(Request::builder().uri("/fast").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
    }

    #[test]
    fn config_binds_and_zero_disables() {
        let cfg = Config::builder()
            .no_process_env()
            .no_process_args()
            .toml_str("[server]\nrequest-timeout-ms = 50000")
            .build()
            .unwrap();
        let server = ServerConfig::from_config(&cfg).unwrap();
        assert_eq!(
            server.request_timeout(),
            Some(Duration::from_millis(50_000))
        );

        let zero = ServerConfig {
            request_timeout_ms: Some(0),
        };
        assert_eq!(zero.request_timeout(), None, "0 = opt out");

        let absent = Config::builder()
            .no_process_env()
            .no_process_args()
            .build()
            .unwrap();
        assert_eq!(
            ServerConfig::from_config(&absent)
                .unwrap()
                .request_timeout(),
            None
        );
    }

    #[test]
    fn invalid_config_is_a_startup_error() {
        let cfg = Config::builder()
            .no_process_env()
            .no_process_args()
            .toml_str("[server]\nrequest-timeout-ms = \"soon\"")
            .build()
            .unwrap();
        assert!(matches!(
            ServerConfig::from_config(&cfg),
            Err(WebError::InvalidConfig {
                section: "server",
                ..
            })
        ));
    }
}
