//! One-call web hardening: config-driven CORS + security headers applied
//! outermost.
//!
//! Apply this **last**, after authentication/route layers. Axum's
//! `route_layer` wraps the routes it is applied to, so hardening installed
//! earlier would sit *inside* later middleware: a 401 from that middleware
//! would lack the headers, and a CORS preflight would be authenticated
//! instead of short-circuited.

use axum::Router;
use rust_boot_core::Config;

use crate::cors::CorsConfig;
use crate::error::WebError;
use crate::security_headers::SecurityHeadersConfig;

/// Apply `security.cors.*` and `security.headers.*` to `router`, outermost.
///
/// Both sections are read straight from the merged [`Config`] (absent ⇒
/// defaults: same-origin CORS, baseline headers). A downstream binary cannot
/// silently lose the policy to linker dead-code elimination the way a `linkme`
/// config component can.
///
/// # Errors
/// An unparseable origin/method/header or an invalid header value is a startup
/// [`WebError::InvalidConfig`], never a request-time panic.
pub fn harden_router<S>(router: Router<S>, config: &Config) -> Result<Router<S>, WebError>
where
    S: Clone + Send + Sync + 'static,
{
    let router = match CorsConfig::from_config(config)?.to_layer()? {
        Some(cors) => router.layer(cors),
        None => router,
    };
    Ok(router.layer(SecurityHeadersConfig::from_config(config)?.to_layer()?))
}

#[cfg(test)]
mod tests {
    use axum::body::Body;
    use axum::http::{header, Method, Request, StatusCode};
    use axum::middleware;
    use axum::routing::get;
    use tower::ServiceExt;

    use super::*;

    fn config(toml: &str) -> Config {
        Config::builder()
            .no_process_env()
            .no_process_args()
            .toml_str(toml)
            .build()
            .unwrap()
    }

    async fn ok() -> &'static str {
        "ok"
    }

    async fn reject(_req: axum::extract::Request, _next: middleware::Next) -> StatusCode {
        StatusCode::UNAUTHORIZED
    }

    fn guarded_router() -> Router {
        Router::new()
            .route("/x", get(ok))
            .route_layer(middleware::from_fn(reject))
    }

    #[tokio::test]
    async fn headers_cover_layers_added_before_hardening() {
        let app = harden_router(guarded_router(), &config("")).unwrap();
        let resp = app
            .oneshot(Request::builder().uri("/x").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(resp.headers()[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
        assert!(resp.headers().contains_key(header::CONTENT_SECURITY_POLICY));
    }

    #[tokio::test]
    async fn preflight_is_answered_before_auth() {
        let cfg = config(
            "[security.cors]\nallowed-origins = [\"https://app.example.com\"]\nallow-credentials = true",
        );
        let app = harden_router(guarded_router(), &cfg).unwrap();
        let resp = app
            .oneshot(
                Request::builder()
                    .method(Method::OPTIONS)
                    .uri("/x")
                    .header(header::ORIGIN, "https://app.example.com")
                    .header(header::ACCESS_CONTROL_REQUEST_METHOD, "GET")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(
            resp.headers()[header::ACCESS_CONTROL_ALLOW_ORIGIN],
            "https://app.example.com"
        );
        assert_eq!(
            resp.headers()[header::ACCESS_CONTROL_ALLOW_CREDENTIALS],
            "true"
        );
        // Headers are outermost, so the preflight carries them too.
        assert_eq!(resp.headers()[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
    }

    #[tokio::test]
    async fn headers_can_be_disabled_while_cors_stays_on() {
        let cfg = config(
            "[security.headers]\nenabled = false\n\n[security.cors]\nallowed-origins = [\"https://app.example.com\"]",
        );
        let app = harden_router(guarded_router(), &cfg).unwrap();
        let resp = app
            .oneshot(
                Request::builder()
                    .uri("/x")
                    .header(header::ORIGIN, "https://app.example.com")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert!(resp.headers().get(header::X_CONTENT_TYPE_OPTIONS).is_none());
        assert_eq!(
            resp.headers()[header::ACCESS_CONTROL_ALLOW_ORIGIN],
            "https://app.example.com"
        );
    }

    #[tokio::test]
    async fn bad_config_fails_at_startup() {
        let cfg = config("[security.cors]\nallowed-origins = [\"not an origin\"]");
        assert!(harden_router(Router::<()>::new(), &cfg).is_err());
    }
}
