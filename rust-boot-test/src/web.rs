//! The in-process web harness (`web` feature): a router without a socket.
//!
//! Same service path production uses — `build_root_router` runs the real
//! `ContextLayer` (correlation/trace extraction, echo), the real controller
//! validation, and the real RFC 7807 error mapping. Only the listener is
//! substituted, so `#[tokio::test]` + `tower::ServiceExt::oneshot` replaces the
//! bind-port-and-poll-for-readiness dance (HLD-03 §6).

use std::sync::Arc;

use axum::body::Body;
use axum::http::{header::HeaderName, HeaderMap, HeaderValue, Method, Request, StatusCode};
use rust_boot_core::context::CORRELATION_HEADER;
use rust_boot_core::AppContext;
use tower::ServiceExt;

use crate::app::TestApp;
use crate::harness::HarnessError;

/// Build-and-serve, honouring whatever slice [`TestApp`] computed. The split
/// from `build()` matters: a sliced graph and a sliced *mount set* have to
/// agree, and this is the only place both are known.
impl TestApp {
    /// Assemble the context and its router (no socket).
    pub fn serve(self) -> Result<TestServer, HarnessError> {
        let include = self.controller_filter.clone();
        let ctx = self.build()?;
        match &include {
            Some(names) => {
                let names: Vec<&str> = names.iter().map(String::as_str).collect();
                TestServer::build(ctx, Some(&names))
            }
            None => TestServer::build(ctx, None),
        }
    }
}

/// A built router over a (possibly sliced) context.
pub struct TestServer {
    ctx: Arc<AppContext>,
    router: axum::Router<()>,
}

impl TestServer {
    /// Validate controllers and assemble the root router (every controller in
    /// the binary).
    pub fn new(ctx: Arc<AppContext>) -> Result<Self, HarnessError> {
        Self::build(ctx, None)
    }

    /// Assemble the router for a controller subset only — the shape a sliced
    /// test needs, because a controller outside the slice may legitimately have
    /// had its collaborators pruned ([`TestApp::web_slice_to`]).
    ///
    /// An unknown controller name yields an empty mount set rather than an
    /// error; `TestApp` validates names when it computes the slice.
    pub fn with_controllers(ctx: Arc<AppContext>, include: &[&str]) -> Result<Self, HarnessError> {
        Self::build(ctx, Some(include))
    }

    /// Serve a router the **caller** composed, over the given context.
    ///
    /// `new` builds `build_root_router(ctx)`, which is the right default but not
    /// the whole story: apps add sub-routers themselves (the actuator is
    /// `nest`-ed by the app, not auto-registered — increment 10), so a test that
    /// wants to exercise *that* composition needs to hand the router in. This is
    /// also how `examples/web-demo` tests its real `/actuator` mount.
    #[must_use]
    pub fn from_app(ctx: Arc<AppContext>, router: axum::Router<()>) -> Self {
        Self { ctx, router }
    }

    fn build(ctx: Arc<AppContext>, include: Option<&[&str]>) -> Result<Self, HarnessError> {
        Ok(Self {
            router: rust_boot_web::build_root_router_selecting(Arc::clone(&ctx), include)?,
            ctx,
        })
    }

    /// The context the server is serving (for direct component assertions
    /// alongside HTTP ones).
    #[must_use]
    pub fn context(&self) -> &Arc<AppContext> {
        &self.ctx
    }

    /// The assembled router, e.g. to mount under a `nest` in a composed test.
    pub fn router(&self) -> &axum::Router<()> {
        &self.router
    }

    /// Add a state-erased sub-router under a path prefix — the shape an app uses
    /// to mount the actuator (`nest("/actuator", rust_boot_actuator::router(ctx))`),
    /// so a test can exercise the same composition without a separate binary.
    #[must_use]
    pub fn nest(mut self, path: &str, router: axum::Router<()>) -> Self {
        self.router = self.router.nest(path, router);
        self
    }

    /// Merge a state-erased router into the root (axum forbids `nest("/", …)`,
    /// so mounting something *at* the served paths takes this form).
    #[must_use]
    pub fn merge(mut self, router: axum::Router<()>) -> Self {
        self.router = self.router.merge(router);
        self
    }

    /// `GET path`.
    #[must_use]
    pub fn get(&self, path: &str) -> TestRequest<'_> {
        self.request(Method::GET, path)
    }

    /// `POST path`.
    #[must_use]
    pub fn post(&self, path: &str) -> TestRequest<'_> {
        self.request(Method::POST, path)
    }

    /// `PUT path`.
    #[must_use]
    pub fn put(&self, path: &str) -> TestRequest<'_> {
        self.request(Method::PUT, path)
    }

    /// `PATCH path`.
    #[must_use]
    pub fn patch(&self, path: &str) -> TestRequest<'_> {
        self.request(Method::PATCH, path)
    }

    /// `DELETE path`.
    #[must_use]
    pub fn delete(&self, path: &str) -> TestRequest<'_> {
        self.request(Method::DELETE, path)
    }

    /// Any method, for the cases the shortcuts do not cover.
    #[must_use]
    pub fn request(&self, method: Method, path: &str) -> TestRequest<'_> {
        TestRequest {
            server: self,
            method,
            path: path.to_string(),
            headers: Vec::new(),
            body: Vec::new(),
        }
    }
}

/// One request being composed.
pub struct TestRequest<'a> {
    server: &'a TestServer,
    method: Method,
    path: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl<'a> TestRequest<'a> {
    /// Add a header (repeat calls accumulate; the last write for a name wins,
    /// as in HTTP).
    #[must_use]
    pub fn header(mut self, name: &str, value: &str) -> Self {
        self.headers.retain(|(k, _)| !k.eq_ignore_ascii_case(name));
        self.headers.push((name.to_string(), value.to_string()));
        self
    }

    /// `authorization: Bearer <token>` — the shape the security extractors
    /// (increment 9) read.
    #[must_use]
    pub fn bearer(mut self, token: &str) -> Self {
        self.headers
            .retain(|(k, _)| !k.eq_ignore_ascii_case("authorization"));
        self.headers
            .push(("authorization".to_string(), format!("Bearer {token}")));
        self
    }

    /// Add one cookie to the `Cookie` header (repeated calls accumulate).
    ///
    /// Browser-session authentication (ADR-0022) reads `Cookie`, so this is
    /// the harness form of a cookie jar without pretending to be one.
    #[must_use]
    pub fn cookie(mut self, name: &str, value: &str) -> Self {
        let pair = format!("{name}={value}");
        if let Some((_, existing)) = self
            .headers
            .iter_mut()
            .find(|(k, _)| k.eq_ignore_ascii_case("cookie"))
        {
            existing.push_str("; ");
            existing.push_str(&pair);
        } else {
            self.headers.push(("cookie".to_string(), pair));
        }
        self
    }

    /// The CSRF echo header (`X-CSRF-Token`) for cookie-authenticated unsafe
    /// requests (ADR-0022).
    #[must_use]
    pub fn csrf(self, token: &str) -> Self {
        self.header("x-csrf-token", token)
    }

    /// A JSON body (also sets `content-type`). A serialisation failure is a bug
    /// in the test, so it panics with the reason rather than returning a
    /// half-built request.
    #[must_use]
    pub fn json(mut self, body: &impl serde::Serialize) -> Self {
        self.body = serde_json::to_vec(body).expect("test payload serialises");
        self = self.header("content-type", "application/json");
        self
    }

    /// A raw body (no media type claimed).
    #[must_use]
    pub fn body(mut self, bytes: impl Into<Vec<u8>>) -> Self {
        self.body = bytes.into();
        self
    }

    /// Pin the correlation id for this request via the header — which is what a
    /// real client does, and what the `ContextLayer` honours.
    ///
    /// There is deliberately **no** "run inside this ambient `RequestContext`"
    /// knob: the layer re-establishes the request context from the incoming
    /// headers (its whole job), so a task-local scope set around `oneshot` would
    /// be overwritten before any handler ran. Offering it would be an API that
    /// silently does nothing (the finding this replaced).
    #[must_use]
    pub fn correlation(self, id: &str) -> Self {
        self.header(CORRELATION_HEADER, id)
    }

    /// Serve it.
    pub async fn send(self) -> TestResponse {
        let mut builder = Request::builder().method(self.method).uri(self.path);
        {
            let headers = builder
                .headers_mut()
                .expect("request headers are present on a fresh builder");
            for (k, v) in &self.headers {
                let name = HeaderName::from_bytes(k.as_bytes())
                    .unwrap_or_else(|e| panic!("test header `{k}` is not a valid name: {e}"));
                headers.insert(
                    name,
                    HeaderValue::from_str(v).expect("valid test header value"),
                );
            }
        }
        let request = builder
            .body(Body::from(self.body))
            .expect("test request builds");

        let router = self.server.router.clone();
        // A built `Router<()>` is infallible at the service boundary: every
        // failure mode has already been mapped to an RFC 7807 response by the
        // web layer, so there is nothing left to unwrap except the trait's
        // `Result` wrapper.
        let response = router
            .oneshot(request)
            .await
            .expect("rust-boot routers do not fail at the service boundary");
        TestResponse::read(response).await
    }
}

/// A served response, fully buffered (bodies here are small by construction).
pub struct TestResponse {
    status: StatusCode,
    headers: HeaderMap,
    body: Vec<u8>,
}

impl TestResponse {
    /// Buffer a served response (the body read is async; `send` awaits it).
    async fn read(response: axum::response::Response) -> Self {
        let status = response.status();
        let headers = response.headers().clone();
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("response body is readable");
        Self {
            status,
            headers,
            body: body.to_vec(),
        }
    }

    /// Status code.
    #[must_use]
    pub fn status(&self) -> StatusCode {
        self.status
    }

    /// Status as a number, for `assert_eq!(resp.status_code(), 404)`.
    #[must_use]
    pub fn status_code(&self) -> u16 {
        self.status.as_u16()
    }

    /// One header value.
    #[must_use]
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).and_then(|v| v.to_str().ok())
    }

    /// All response headers.
    #[must_use]
    pub fn headers(&self) -> &HeaderMap {
        &self.headers
    }

    /// Body as text (lossy, so binary payloads never panic an assertion).
    #[must_use]
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    /// Raw body.
    #[must_use]
    pub fn body(&self) -> &[u8] {
        &self.body
    }

    /// The `content-type` value.
    #[must_use]
    pub fn content_type(&self) -> Option<&str> {
        self.header("content-type")
    }

    /// Whether the response is the RFC 7807 problem shape (the web layer's
    /// error mapping — `application/problem+json`, HLD-03 §1.3).
    #[must_use]
    pub fn is_problem(&self) -> bool {
        self.content_type()
            .is_some_and(|ct| ct.starts_with(rust_boot_web::PROBLEM_JSON))
    }

    /// Decode the body as JSON.
    ///
    /// # Panics
    /// When the body is not valid JSON for `T` — with the offending text in the
    /// message, because a wrong-shape response is exactly what a test wants to
    /// see verbatim.
    #[must_use]
    pub fn json<T: serde::de::DeserializeOwned>(&self) -> T {
        serde_json::from_slice(&self.body)
            .unwrap_or_else(|e| panic!("response is not the expected JSON ({e}): {}", self.text()))
    }

    /// The body as a loose JSON value (empty object when unparseable), for
    /// `assert_eq!(v["status"], 404)` style checks.
    #[must_use]
    pub fn json_value(&self) -> serde_json::Value {
        serde_json::from_slice(&self.body).unwrap_or_default()
    }
}
