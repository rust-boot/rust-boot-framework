//! Response normalization: **every** error a client can receive from a
//! rust-boot router is `application/problem+json` (LLD-03 §5, §9).
//!
//! `AppError` already serializes to RFC 7807, and `not_found_fallback` returns
//! one — but rejections raised *before* a handler body runs never pass through
//! `AppError`: axum's own `Path`/`Json`/`Query` rejections and its
//! method-not-allowed response are produced by the framework's extractor
//! machinery as `400 text/plain` / `405` with a bare body. That inconsistency
//! was found by `rust-boot-test` in increment 12 (recorded in LLD-03 §9): two
//! error shapes from one router is exactly what `@ControllerAdvice` exists to
//! prevent in Spring.
//!
//! This layer closes it at the one place that sees every response, and does it
//! *conservatively*:
//!
//! - only `status >= 400`, and only when the body is not already a problem
//!   document — so the layer is idempotent and never double-wraps (that check is
//!   also the documented opt-out for a bespoke error body);
//! - a declared body larger than [`MAX_NORMALIZE_BYTES`] is left byte-exact and
//!   never consumed, so a handler that streams a large error keeps its bytes;
//! - **5xx bodies are dropped, not echoed**: the original text can carry driver
//!   or SQL internals, which is the same rule `AppError::Internal` follows
//!   (see `internal_errors_do_not_leak_cause`);
//! - unrelated headers survive — `allow` on a 405, `retry-after` on a 429, and
//!   the correlation echo, because this layer sits *inside* `ContextLayer`.

use std::future::Future;
use std::pin::Pin;
use std::task::{Context as TaskContext, Poll};

use axum::body::Body;
use axum::extract::Request;
use axum::http::{header, HeaderValue, Response, StatusCode};
use http_body_util::BodyExt;
use tower::{Layer, Service};

use crate::error::{ProblemDetail, PROBLEM_JSON};

/// `ProblemDetail.type` for a request that never reached a handler (axum
/// extractor rejection, method not allowed).
pub const REJECTED_KIND: &str = "https://rust-boot.dev/errors/request-rejected";

/// `ProblemDetail.type` for a non-problem 5xx (a server-side failure reported
/// without an `AppError`). The body is deliberately not carried over.
pub const INTERNAL_KIND: &str = "https://rust-boot.dev/errors/internal";

/// Bodies at most this large are read for normalization. A streamed body that
/// exceeds it while being read is rewritten from a prefix and marked.
pub const MAX_NORMALIZE_BYTES: usize = 8 * 1024;

/// [`tower::Layer`] wrapping a router service with [`ProblemService`].
#[derive(Clone, Copy, Debug, Default)]
pub struct ProblemLayer;

impl ProblemLayer {
    /// The layer (stateless: the policy is the RFC, not configuration).
    #[must_use]
    pub fn new() -> Self {
        Self
    }
}

impl<S> Layer<S> for ProblemLayer {
    type Service = ProblemService<S>;

    fn layer(&self, inner: S) -> Self::Service {
        ProblemService { inner }
    }
}

/// The service that normalizes error responses.
#[derive(Clone, Debug)]
pub struct ProblemService<S> {
    inner: S,
}

impl<S> Service<Request> for ProblemService<S>
where
    S: Service<Request, Response = Response<Body>, Error = std::convert::Infallible>
        + Clone
        + Send
        + 'static,
    S::Future: Send + 'static,
{
    type Response = Response<Body>;
    type Error = std::convert::Infallible;
    type Future =
        Pin<Box<dyn Future<Output = Result<Self::Response, Self::Error>> + Send + 'static>>;

    fn poll_ready(&mut self, cx: &mut TaskContext<'_>) -> Poll<Result<(), Self::Error>> {
        self.inner.poll_ready(cx)
    }

    fn call(&mut self, req: Request) -> Self::Future {
        // Clone-on-call, exactly like `ContextService`: take a ready inner for
        // this request and leave a clone behind in `self`.
        let mut inner = self.inner.clone();
        std::mem::swap(&mut self.inner, &mut inner);
        Box::pin(async move {
            // No `ready()` round-trip: axum's Router service is infallibly and
            // always ready (no backpressure state), which is the same
            // assumption `ContextService` makes.
            let response = inner.call(req).await?;
            Ok(normalize(response).await)
        })
    }
}

/// Rewrite `response` when it is an error in a shape the framework did not define.
async fn normalize(response: Response<Body>) -> Response<Body> {
    let status = response.status();
    if status.as_u16() < 400 || is_problem(response.headers()) {
        return response;
    }
    // A declared, oversized body is left untouched — and notably never read, so
    // a large error page streams exactly as the handler wrote it.
    if declared_length(response.headers()).is_some_and(|len| len > MAX_NORMALIZE_BYTES) {
        return response;
    }

    let (mut parts, body) = response.into_parts();
    let (text, read_failed) = collect_capped(body).await;
    let (kind, title) = classify(status);

    // 5xx: the body is the server's business. 4xx: it is the rejection reason,
    // which is genuinely useful to the caller.
    let detail = if status.is_server_error() || read_failed {
        None
    } else {
        text.map(|t| t.trim().to_owned()).filter(|t| !t.is_empty())
    };

    let problem = ProblemDetail {
        kind,
        title,
        status: status.as_u16(),
        detail,
        instance: None,
        errors: None,
    };
    let json = serde_json::to_vec(&problem).unwrap_or_else(|_| b"{}".to_vec());

    // Keep every other header (allow / retry-after / correlation echo) and
    // replace only what describes the body we just built.
    parts
        .headers
        .insert(header::CONTENT_TYPE, HeaderValue::from_static(PROBLEM_JSON));
    parts.headers.remove(header::CONTENT_LENGTH);
    parts.headers.remove(header::TRANSFER_ENCODING);
    parts
        .headers
        .insert(header::CONTENT_LENGTH, HeaderValue::from(json.len()));
    Response::from_parts(parts, Body::from(json))
}

/// `type` + `title` for a status being rewritten.
fn classify(status: StatusCode) -> (&'static str, &'static str) {
    let title = status.canonical_reason().unwrap_or("Error");
    if status.is_server_error() {
        (INTERNAL_KIND, title)
    } else {
        (REJECTED_KIND, title)
    }
}

fn is_problem(headers: &header::HeaderMap) -> bool {
    headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|ct| ct.trim_start().starts_with(PROBLEM_JSON))
}

fn declared_length(headers: &header::HeaderMap) -> Option<usize> {
    headers
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.parse::<usize>().ok())
}

/// Read up to [`MAX_NORMALIZE_BYTES`] lossily. Returns the text (with an
/// in-band marker when clipped) and whether a frame failed.
async fn collect_capped(body: Body) -> (Option<String>, bool) {
    let mut buf: Vec<u8> = Vec::new();
    let mut truncated = false;
    let mut pinned = std::pin::pin!(body);
    loop {
        match pinned.as_mut().frame().await {
            Some(Ok(frame)) => {
                if let Some(data) = frame.data_ref() {
                    let room = MAX_NORMALIZE_BYTES.saturating_sub(buf.len());
                    if data.len() > room {
                        buf.extend_from_slice(&data[..room]);
                        truncated = true;
                        break;
                    }
                    buf.extend_from_slice(data);
                }
                // trailers are not an error condition here
            }
            Some(Err(_)) => return (None, true),
            None => break,
        }
    }
    let mut text = String::from_utf8_lossy(&buf).into_owned();
    if truncated {
        text.push_str("…[truncated]");
    }
    (Some(text), false)
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn body_of(response: Response<Body>) -> String {
        let bytes = BodyExt::collect(response.into_body())
            .await
            .expect("body is readable")
            .to_bytes();
        String::from_utf8_lossy(&bytes).into_owned()
    }

    fn error_response(
        status: StatusCode,
        ct: &str,
        body: String,
        len: Option<usize>,
    ) -> Response<Body> {
        let mut b = Response::builder()
            .status(status)
            .header(header::CONTENT_TYPE, ct);
        if let Some(len) = len {
            b = b.header(header::CONTENT_LENGTH, len);
        }
        b.body(Body::from(body)).unwrap()
    }

    #[tokio::test]
    async fn success_is_passed_through_untouched() {
        let out = normalize(
            Response::builder()
                .status(StatusCode::OK)
                .header(header::CONTENT_TYPE, "text/plain")
                .body(Body::from("hello"))
                .unwrap(),
        )
        .await;
        assert_eq!(out.status(), StatusCode::OK);
        assert_eq!(
            out.headers().get(header::CONTENT_TYPE).unwrap(),
            "text/plain"
        );
        assert_eq!(body_of(out).await, "hello");
    }

    #[tokio::test]
    async fn an_already_problem_body_is_not_double_wrapped() {
        let original = r#"{"type":"x","title":"T","status":404}"#;
        let out = normalize(error_response(
            StatusCode::NOT_FOUND,
            PROBLEM_JSON,
            original.to_owned(),
            None,
        ))
        .await;
        assert_eq!(body_of(out).await, original);
    }

    #[tokio::test]
    async fn client_rejection_text_becomes_detail() {
        let out = normalize(error_response(
            StatusCode::BAD_REQUEST,
            "text/plain; charset=utf-8",
            "Invalid URL: Cannot parse `nope` to a `u64`".to_owned(),
            None,
        ))
        .await;
        assert_eq!(
            out.headers().get(header::CONTENT_TYPE).unwrap(),
            PROBLEM_JSON
        );
        let v: serde_json::Value = serde_json::from_str(&body_of(out).await).unwrap();
        assert_eq!(v["type"], REJECTED_KIND);
        assert_eq!(v["status"], 400);
        assert_eq!(v["title"], "Bad Request");
        assert!(
            v["detail"]
                .as_str()
                .unwrap()
                .contains("Cannot parse `nope`"),
            "{v}"
        );
    }

    #[tokio::test]
    async fn server_error_body_never_reaches_the_client() {
        let out = normalize(error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "text/plain",
            "connection refused to db-1:5432 password=hunter2".to_owned(),
            None,
        ))
        .await;
        let body = body_of(out).await;
        let v: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["type"], INTERNAL_KIND);
        assert_eq!(v["status"], 500);
        assert!(v.get("detail").is_none(), "5xx detail leaked: {v}");
        assert!(
            !body.contains("hunter2") && !body.contains("db-1"),
            "{body}"
        );
    }

    /// Declared-oversized bodies are neither read nor rewritten (no buffering,
    /// no truncation of something a handler deliberately streamed).
    #[tokio::test]
    async fn declared_oversized_body_is_left_alone() {
        let big = "x".repeat(MAX_NORMALIZE_BYTES + 10);
        let len = big.len();
        let out = normalize(error_response(
            StatusCode::BAD_REQUEST,
            "text/plain",
            big,
            Some(len),
        ))
        .await;
        assert_eq!(
            out.headers().get(header::CONTENT_TYPE).unwrap(),
            "text/plain"
        );
        assert_eq!(body_of(out).await.len(), MAX_NORMALIZE_BYTES + 10);
    }

    #[tokio::test]
    async fn unrelated_headers_survive_and_empty_bodies_have_no_detail() {
        let response = Response::builder()
            .status(StatusCode::METHOD_NOT_ALLOWED)
            .header(header::ALLOW, "GET, POST")
            .header(header::CONTENT_TYPE, "text/plain")
            .header("x-correlation-id", "c-1")
            .body(Body::from(""))
            .unwrap();

        let out = normalize(response).await;
        let allow = out
            .headers()
            .get(header::ALLOW)
            .cloned()
            .expect("allow preserved");
        let correlation = out
            .headers()
            .get("x-correlation-id")
            .cloned()
            .expect("echo kept");
        let declared = out
            .headers()
            .get(header::CONTENT_LENGTH)
            .cloned()
            .expect("length set");
        let v: serde_json::Value = serde_json::from_str(&body_of(out).await).unwrap();
        assert_eq!(v["status"], 405);
        assert_eq!(v["title"], "Method Not Allowed");
        assert!(
            v.get("detail").is_none(),
            "empty rejection body ⇒ no detail: {v}"
        );
        assert_eq!(allow, "GET, POST", "405 must keep its Allow header");
        assert_eq!(correlation, "c-1");
        assert_eq!(
            declared,
            HeaderValue::from(serde_json::to_vec(&v).unwrap().len()),
            "content-length describes the new body"
        );
    }

    #[tokio::test]
    async fn streamed_oversize_is_marked_not_silently_cut() {
        // No content-length: the cap is only discovered while streaming.
        let big = "e".repeat(MAX_NORMALIZE_BYTES + 5);
        let out = normalize(error_response(
            StatusCode::BAD_REQUEST,
            "text/plain",
            big,
            None,
        ))
        .await;
        let v: serde_json::Value = serde_json::from_str(&body_of(out).await).unwrap();
        let detail = v["detail"].as_str().unwrap();
        assert_eq!(detail.len(), MAX_NORMALIZE_BYTES + "…[truncated]".len());
        assert!(
            detail.ends_with("[truncated]"),
            "tail: {}",
            &detail[detail.len() - 40..]
        );
    }
}
