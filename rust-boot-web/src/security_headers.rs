//! Security response headers (OWASP baseline), bound from `security.headers.*`
//! and applied as a `tower` layer (LLD-03 §3, HLD-03 §2).
//!
//! Applied by [`build_root_router`](crate::build_root_router) as the
//! outermost layer, so *every* response carries them — handlers, extractor
//! rejections, RFC 7807 problem bodies, and the 404 fallback alike. Values set
//! here overwrite anything a handler wrote for the same header: a handler must
//! not be able to weaken a policy the operator configured.
//!
//! Defaults follow the Spring Security header defaults:
//!
//! | Header | Default |
//! |---|---|
//! | `X-Content-Type-Options` | `nosniff` |
//! | `X-Frame-Options` | `DENY` |
//! | `Strict-Transport-Security` | `max-age=31536000` |
//! | `Referrer-Policy` | `no-referrer` |
//! | `Content-Security-Policy` | `default-src 'self'` |
//!
//! HSTS is harmless over plain HTTP (browsers ignore it), so it is on by
//! default like the rest.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context as TaskCtx, Poll};

use axum::extract::Request;
use axum::http::{header, HeaderName, HeaderValue, Response};
use tower::{Layer, Service};

use crate::error::WebError;

/// The config prefix [`SecurityHeadersConfig`] binds: `security.headers.*`.
pub const CONFIG_PREFIX: &str = "security.headers";

/// Default `Strict-Transport-Security` max-age (one year).
pub const DEFAULT_HSTS_MAX_AGE_SECS: u64 = 31_536_000;

/// Default `Content-Security-Policy`.
pub const DEFAULT_CSP: &str = "default-src 'self'";

/// The `X-Frame-Options` header name.
const X_FRAME_OPTIONS: HeaderName = HeaderName::from_static("x-frame-options");

/// `X-Frame-Options` policy.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FrameOptions {
    /// `X-Frame-Options: DENY` (default) — no framing at all.
    #[default]
    Deny,
    /// `X-Frame-Options: SAMEORIGIN` — only same-origin framing.
    SameOrigin,
    /// Do not emit the header (the CSP `frame-ancestors` directive becomes the
    /// only control).
    Disabled,
}

impl FrameOptions {
    /// The header value, if this policy emits one.
    #[must_use]
    pub fn header_value(self) -> Option<&'static str> {
        match self {
            Self::Deny => Some("DENY"),
            Self::SameOrigin => Some("SAMEORIGIN"),
            Self::Disabled => None,
        }
    }
}

/// `Strict-Transport-Security` settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "kebab-case", default, deny_unknown_fields)]
pub struct HstsConfig {
    /// Emit the header at all.
    pub enabled: bool,
    /// `max-age` in seconds. `0` is the "forget my HSTS" value; keep the
    /// default unless you are deliberately tearing HSTS down.
    pub max_age_secs: u64,
    /// Add `includeSubDomains`.
    pub include_subdomains: bool,
    /// Add `preload` (opt-in to the browser preload list).
    pub preload: bool,
}

impl Default for HstsConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            max_age_secs: DEFAULT_HSTS_MAX_AGE_SECS,
            include_subdomains: false,
            preload: false,
        }
    }
}

impl HstsConfig {
    /// The header value, or `None` when disabled.
    #[must_use]
    pub fn header_value(&self) -> Option<String> {
        if !self.enabled {
            return None;
        }
        let mut value = format!("max-age={}", self.max_age_secs);
        if self.include_subdomains {
            value.push_str("; includeSubDomains");
        }
        if self.preload {
            value.push_str("; preload");
        }
        Some(value)
    }
}

/// `security.headers.*` configuration.
///
/// Plain serde (`from_config`), strict: a typo in the section aborts startup
/// instead of silently disabling a header. An absent section is all defaults.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "kebab-case", default, deny_unknown_fields)]
pub struct SecurityHeadersConfig {
    /// Master switch (default on). `false` emits no security headers.
    pub enabled: bool,
    /// Emit `X-Content-Type-Options: nosniff`.
    pub x_content_type_options: bool,
    /// `X-Frame-Options` policy.
    pub frame_options: FrameOptions,
    /// `Referrer-Policy` value; `None` (or an empty string) disables it.
    pub referrer_policy: Option<String>,
    /// `Strict-Transport-Security` settings.
    pub hsts: HstsConfig,
    /// `Content-Security-Policy` value; `None` (or an empty string) disables
    /// it. The default (`default-src 'self'`) blocks inline scripts and
    /// cross-origin loads, which is what most JSON APIs want; a
    /// server-rendered UI has to relax it explicitly.
    pub content_security_policy: Option<String>,
}

impl Default for SecurityHeadersConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            x_content_type_options: true,
            frame_options: FrameOptions::default(),
            referrer_policy: Some("no-referrer".to_owned()),
            hsts: HstsConfig::default(),
            content_security_policy: Some(DEFAULT_CSP.to_owned()),
        }
    }
}

impl SecurityHeadersConfig {
    /// Bind `security.headers.*` from the merged config (absent ⇒ defaults).
    pub fn from_config(config: &rust_boot_core::Config) -> Result<Self, WebError> {
        config
            .extract_prefix(CONFIG_PREFIX)
            .map_err(|e| WebError::InvalidConfig {
                section: CONFIG_PREFIX,
                message: e.to_string(),
            })
    }

    /// Validate and pre-render the header set.
    pub fn to_layer(&self) -> Result<SecurityHeadersLayer, WebError> {
        let mut headers: Vec<(HeaderName, HeaderValue)> = Vec::new();

        if !self.enabled {
            return Ok(SecurityHeadersLayer::from_headers(headers));
        }

        if self.x_content_type_options {
            headers.push((
                header::X_CONTENT_TYPE_OPTIONS,
                HeaderValue::from_static("nosniff"),
            ));
        }

        if let Some(value) = self.frame_options.header_value() {
            headers.push((X_FRAME_OPTIONS, HeaderValue::from_static(value)));
        }

        if let Some(hsts) = self.hsts.header_value() {
            headers.push((
                header::STRICT_TRANSPORT_SECURITY,
                header_value("security.headers.hsts", &hsts)?,
            ));
        }

        if let Some(referrer) = self.referrer_policy.as_deref().filter(|v| !v.is_empty()) {
            headers.push((
                header::REFERRER_POLICY,
                header_value("security.headers.referrer-policy", referrer)?,
            ));
        }

        if let Some(csp) = self
            .content_security_policy
            .as_deref()
            .filter(|v| !v.is_empty())
        {
            headers.push((
                header::CONTENT_SECURITY_POLICY,
                header_value("security.headers.content-security-policy", csp)?,
            ));
        }

        Ok(SecurityHeadersLayer::from_headers(headers))
    }
}

/// Turn a configured string into a header value, attributing failures to the
/// config section instead of panicking at request time.
fn header_value(section: &'static str, raw: &str) -> Result<HeaderValue, WebError> {
    HeaderValue::from_str(raw).map_err(|e| WebError::InvalidConfig {
        section,
        message: e.to_string(),
    })
}

/// A `tower::Layer` that stamps the configured security headers onto every
/// response.
#[derive(Clone, Debug, Default)]
pub struct SecurityHeadersLayer {
    headers: Arc<[(HeaderName, HeaderValue)]>,
}

impl SecurityHeadersLayer {
    /// A layer from a validated config.
    pub fn new(config: &SecurityHeadersConfig) -> Result<Self, WebError> {
        config.to_layer()
    }

    fn from_headers(headers: Vec<(HeaderName, HeaderValue)>) -> Self {
        Self {
            headers: headers.into(),
        }
    }
}

impl<S> Layer<S> for SecurityHeadersLayer {
    type Service = SecurityHeadersService<S>;

    fn layer(&self, inner: S) -> Self::Service {
        SecurityHeadersService {
            inner,
            headers: Arc::clone(&self.headers),
        }
    }
}

/// The [`Service`] produced by [`SecurityHeadersLayer`].
#[derive(Clone, Debug)]
pub struct SecurityHeadersService<S> {
    inner: S,
    headers: Arc<[(HeaderName, HeaderValue)]>,
}

impl<S, B> Service<Request> for SecurityHeadersService<S>
where
    S: Service<Request, Response = Response<B>> + Clone + Send + 'static,
    S::Future: Send + 'static,
    B: Send + 'static,
{
    type Response = Response<B>;
    type Error = S::Error;
    type Future =
        Pin<Box<dyn Future<Output = Result<Self::Response, Self::Error>> + Send + 'static>>;

    fn poll_ready(&mut self, cx: &mut TaskCtx<'_>) -> Poll<Result<(), Self::Error>> {
        self.inner.poll_ready(cx)
    }

    fn call(&mut self, req: Request) -> Self::Future {
        // Clone-on-call (the tower middleware pattern): leave a ready inner
        // behind in `self`.
        let mut inner = self.inner.clone();
        std::mem::swap(&mut self.inner, &mut inner);
        let headers = Arc::clone(&self.headers);

        Box::pin(async move {
            let mut response = inner.call(req).await?;
            for (name, value) in headers.iter() {
                // Authoritative: overwrite a handler-set value rather than
                // letting a handler weaken the configured policy.
                response.headers_mut().insert(name.clone(), value.clone());
            }
            Ok(response)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use rust_boot_core::Config;

    fn config(toml: &str) -> SecurityHeadersConfig {
        Config::builder()
            .no_process_env()
            .no_process_args()
            .toml_str(toml)
            .build()
            .unwrap()
            .extract_prefix(CONFIG_PREFIX)
            .unwrap()
    }

    #[test]
    fn defaults_emit_the_baseline_set() {
        let layer = SecurityHeadersConfig::default().to_layer().unwrap();
        let names: Vec<&HeaderName> = layer.headers.iter().map(|(n, _)| n).collect();
        assert!(names.contains(&&header::X_CONTENT_TYPE_OPTIONS));
        assert!(names.contains(&&header::STRICT_TRANSPORT_SECURITY));
        assert!(names.contains(&&header::REFERRER_POLICY));
        assert!(names.contains(&&header::CONTENT_SECURITY_POLICY));
        assert!(names.contains(&&X_FRAME_OPTIONS));
    }

    #[test]
    fn absent_section_is_all_defaults() {
        assert_eq!(config(""), SecurityHeadersConfig::default());
    }

    #[test]
    fn section_binds_and_overrides() {
        let cfg = config(
            r#"
[security.headers]
x-content-type-options = false
frame-options = "same-origin"
referrer-policy = "strict-origin-when-cross-origin"
content-security-policy = "default-src 'none'"

[security.headers.hsts]
max-age-secs = 60
"#,
        );
        assert!(!cfg.x_content_type_options);
        assert_eq!(cfg.frame_options, FrameOptions::SameOrigin);
        assert_eq!(
            cfg.referrer_policy.as_deref(),
            Some("strict-origin-when-cross-origin")
        );
        assert_eq!(cfg.hsts.max_age_secs, 60);
        assert!(cfg.hsts.enabled, "hsts default fields survive");
    }

    #[test]
    fn disabled_emits_nothing() {
        let cfg = config("[security.headers]\nenabled = false");
        let layer = cfg.to_layer().unwrap();
        assert!(layer.headers.is_empty());
    }

    #[test]
    fn hsts_value_renders_directives() {
        let hsts = HstsConfig {
            max_age_secs: 10,
            include_subdomains: true,
            preload: true,
            ..HstsConfig::default()
        };
        assert_eq!(
            hsts.header_value().as_deref(),
            Some("max-age=10; includeSubDomains; preload")
        );
    }

    #[test]
    fn invalid_header_value_is_a_startup_error() {
        let cfg = SecurityHeadersConfig {
            content_security_policy: Some("bad\nvalue".to_owned()),
            ..SecurityHeadersConfig::default()
        };
        let err = cfg.to_layer().unwrap_err();
        assert!(matches!(err, WebError::InvalidConfig { .. }), "{err:?}");
    }

    #[tokio::test]
    async fn service_stamps_and_overwrites_headers() {
        let svc = SecurityHeadersLayer::new(&SecurityHeadersConfig::default())
            .unwrap()
            .layer(tower::service_fn(|_req: Request| async {
                Ok::<_, std::convert::Infallible>(
                    Response::builder()
                        .header(header::X_CONTENT_TYPE_OPTIONS, "handler-value")
                        .body(Body::empty())
                        .unwrap(),
                )
            }));
        let resp = tower::ServiceExt::oneshot(
            svc,
            Request::builder().uri("/").body(Body::empty()).unwrap(),
        )
        .await
        .unwrap();
        assert_eq!(resp.headers()[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
        assert_eq!(resp.headers()[header::REFERRER_POLICY], "no-referrer");
    }
}
