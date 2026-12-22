//! Declarative CORS policy, bound from `security.cors.*` (LLD-03 §3/§7).
//!
//! Resolves LLD-03 §7's open question ("permissive vs config-driven") in
//! favour of config-driven and **secure by default**: an absent section (or an
//! empty `allowed-origins`) installs no `CorsLayer` at all, which is exactly
//! the browser's same-origin policy. Cross-origin access is opt-in, one origin
//! list at a time.
//!
//! `*` is accepted as an origin only when `allow-credentials` is false:
//! browsers reject `Access-Control-Allow-Origin: *` together with credentials,
//! and `tower-http` panics on that combination, so it is a startup error here
//! instead.

use std::time::Duration;

use axum::http::{HeaderName, HeaderValue, Method};
use tower_http::cors::{AllowOrigin, CorsLayer};

use crate::error::WebError;

/// The config prefix [`CorsConfig`] binds: `security.cors`.
pub const CONFIG_PREFIX: &str = "security.cors";

/// `security.cors.*` configuration.
///
/// Plain serde (`from_config`), strict: a typo aborts startup instead of
/// silently loosening (or tightening) the policy.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "kebab-case", default, deny_unknown_fields)]
pub struct CorsConfig {
    /// Master switch (default on). With no origins configured the policy is
    /// still same-origin, so this only matters when origins are set.
    pub enabled: bool,
    /// Exact origins allowed to call the API cross-origin
    /// (`https://app.example.com`), or `*` (credentials must then be off).
    /// Empty (default) = same-origin only, no `CorsLayer`.
    pub allowed_origins: Vec<String>,
    /// Methods advertised on preflight.
    pub allowed_methods: Vec<String>,
    /// Request headers advertised on preflight.
    pub allowed_headers: Vec<String>,
    /// Response headers the browser may expose to scripts.
    pub exposed_headers: Vec<String>,
    /// Send `Access-Control-Allow-Credentials: true` (cookies / authorization
    /// headers on cross-origin requests).
    pub allow_credentials: bool,
    /// `Access-Control-Max-Age` in seconds (how long a preflight is cached).
    pub max_age_secs: u64,
}

impl Default for CorsConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            allowed_origins: Vec::new(),
            allowed_methods: ["GET", "POST", "PUT", "PATCH", "DELETE", "OPTIONS"]
                .map(str::to_owned)
                .to_vec(),
            allowed_headers: ["authorization", "content-type", "accept"]
                .map(str::to_owned)
                .to_vec(),
            exposed_headers: vec!["www-authenticate".to_owned()],
            allow_credentials: false,
            max_age_secs: 3600,
        }
    }
}

impl CorsConfig {
    /// Bind `security.cors.*` from the merged config (absent ⇒ defaults,
    /// which means same-origin only).
    pub fn from_config(config: &rust_boot_core::Config) -> Result<Self, WebError> {
        config
            .extract_prefix(CONFIG_PREFIX)
            .map_err(|e| WebError::InvalidConfig {
                section: CONFIG_PREFIX,
                message: e.to_string(),
            })
    }

    /// Validate and build the layer. `None` means "no CORS layer": disabled or
    /// no origins configured (same-origin policy).
    pub fn to_layer(&self) -> Result<Option<CorsLayer>, WebError> {
        if !self.enabled || self.allowed_origins.is_empty() {
            return Ok(None);
        }

        let wildcard = self.allowed_origins.iter().any(|o| o == "*");
        if wildcard && self.allow_credentials {
            return Err(WebError::InvalidConfig {
                section: CONFIG_PREFIX,
                message: "`allow-credentials` cannot be combined with a `*` origin".to_owned(),
            });
        }
        if wildcard && self.allowed_origins.len() > 1 {
            return Err(WebError::InvalidConfig {
                section: CONFIG_PREFIX,
                message: "`*` cannot be combined with explicit origins".to_owned(),
            });
        }

        let origin = if wildcard {
            AllowOrigin::any()
        } else {
            let origins = self
                .allowed_origins
                .iter()
                .map(|o| origin_value(o))
                .collect::<Result<Vec<_>, _>>()?;
            AllowOrigin::list(origins)
        };

        let methods = self
            .allowed_methods
            .iter()
            .map(|m| {
                Method::from_bytes(m.as_bytes()).map_err(|e| WebError::InvalidConfig {
                    section: CONFIG_PREFIX,
                    message: format!("invalid method `{m}`: {e}"),
                })
            })
            .collect::<Result<Vec<_>, _>>()?;

        let headers = self
            .allowed_headers
            .iter()
            .map(|h| header_name("allowed-headers", h))
            .collect::<Result<Vec<_>, _>>()?;

        let exposed = self
            .exposed_headers
            .iter()
            .map(|h| header_name("exposed-headers", h))
            .collect::<Result<Vec<_>, _>>()?;

        let mut layer = CorsLayer::new()
            .allow_origin(origin)
            .allow_methods(methods)
            .allow_headers(headers)
            .max_age(Duration::from_secs(self.max_age_secs));
        if !exposed.is_empty() {
            layer = layer.expose_headers(exposed);
        }
        if self.allow_credentials {
            layer = layer.allow_credentials(true);
        }
        Ok(Some(layer))
    }
}

fn header_value(field: &str, raw: &str) -> Result<HeaderValue, WebError> {
    HeaderValue::from_str(raw).map_err(|e| WebError::InvalidConfig {
        section: CONFIG_PREFIX,
        message: format!("invalid `{field}` entry `{raw}`: {e}"),
    })
}

/// An origin is more than a valid header value: it must be a URI with a scheme
/// and an authority (`null` is the opaque origin browsers send from sandboxed
/// documents and is allowed verbatim).
fn origin_value(raw: &str) -> Result<HeaderValue, WebError> {
    let value = header_value("allowed-origins", raw)?;
    if raw != "null" {
        let uri: axum::http::Uri = raw.parse().map_err(|e| WebError::InvalidConfig {
            section: CONFIG_PREFIX,
            message: format!("invalid `allowed-origins` entry `{raw}`: {e}"),
        })?;
        if uri.scheme().is_none() || uri.authority().is_none() {
            return Err(WebError::InvalidConfig {
                section: CONFIG_PREFIX,
                message: format!(
                    "invalid `allowed-origins` entry `{raw}`: expected `scheme://host[:port]`"
                ),
            });
        }
    }
    Ok(value)
}

fn header_name(field: &str, raw: &str) -> Result<HeaderName, WebError> {
    HeaderName::from_bytes(raw.as_bytes()).map_err(|e| WebError::InvalidConfig {
        section: CONFIG_PREFIX,
        message: format!("invalid `{field}` entry `{raw}`: {e}"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::extract::Request;
    use axum::http::{header, StatusCode};
    use rust_boot_core::Config;
    use tower::Layer as _;

    fn config(toml: &str) -> CorsConfig {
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
    fn absent_section_installs_no_layer() {
        let cfg = config("");
        assert!(cfg.to_layer().unwrap().is_none());
    }

    #[test]
    fn section_binds() {
        let cfg = config(
            r#"
[security.cors]
allowed-origins = ["https://app.example.com"]
allow-credentials = true
allowed-methods = ["GET", "POST"]
max-age-secs = 60
"#,
        );
        assert_eq!(cfg.allowed_origins, ["https://app.example.com"]);
        assert!(cfg.allow_credentials);
        assert_eq!(cfg.allowed_methods, ["GET", "POST"]);
        assert_eq!(cfg.max_age_secs, 60);
    }

    #[test]
    fn wildcard_with_credentials_is_rejected() {
        let cfg = CorsConfig {
            allowed_origins: vec!["*".to_owned()],
            allow_credentials: true,
            ..CorsConfig::default()
        };
        assert!(matches!(
            cfg.to_layer().unwrap_err(),
            WebError::InvalidConfig { .. }
        ));
    }

    #[test]
    fn invalid_origin_is_rejected() {
        let cfg = CorsConfig {
            allowed_origins: vec!["not an origin".to_owned()],
            ..CorsConfig::default()
        };
        assert!(matches!(
            cfg.to_layer().unwrap_err(),
            WebError::InvalidConfig { .. }
        ));
    }

    fn service(
        cfg: CorsConfig,
    ) -> impl tower::Service<
        Request,
        Response = axum::response::Response,
        Error = std::convert::Infallible,
    > {
        let layer = cfg.to_layer().unwrap().expect("layer configured");
        layer.layer(tower::service_fn(|_req: Request| async {
            Ok::<_, std::convert::Infallible>(axum::response::Response::new(Body::empty()))
        }))
    }

    #[tokio::test]
    async fn allowed_origin_is_echoed() {
        let cfg = CorsConfig {
            allowed_origins: vec!["https://app.example.com".to_owned()],
            ..CorsConfig::default()
        };
        let resp = tower::ServiceExt::oneshot(
            service(cfg),
            Request::builder()
                .uri("/")
                .header(header::ORIGIN, "https://app.example.com")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
        assert_eq!(
            resp.headers()[header::ACCESS_CONTROL_ALLOW_ORIGIN],
            "https://app.example.com"
        );
    }

    #[tokio::test]
    async fn preflight_is_answered_without_reaching_the_inner_service() {
        let cfg = CorsConfig {
            allowed_origins: vec!["https://app.example.com".to_owned()],
            ..CorsConfig::default()
        };
        let resp = tower::ServiceExt::oneshot(
            service(cfg),
            Request::builder()
                .method(Method::OPTIONS)
                .uri("/orders")
                .header(header::ORIGIN, "https://app.example.com")
                .header(header::ACCESS_CONTROL_REQUEST_METHOD, "POST")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        assert!(resp
            .headers()
            .contains_key(header::ACCESS_CONTROL_ALLOW_METHODS));
    }

    #[tokio::test]
    async fn foreign_origin_gets_no_allow_header() {
        let cfg = CorsConfig {
            allowed_origins: vec!["https://app.example.com".to_owned()],
            ..CorsConfig::default()
        };
        let resp = tower::ServiceExt::oneshot(
            service(cfg),
            Request::builder()
                .uri("/")
                .header(header::ORIGIN, "https://evil.example.com")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
        assert!(resp
            .headers()
            .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
            .is_none());
    }
}
