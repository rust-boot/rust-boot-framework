//! Web errors.
//!
//! - **`WebError`** — a *startup* (assembly-time) error surfaced before serving
//!   (ADR-0011 §Decision.3; produced by `validate_controllers`/`build_root_router`).
//! - **`AppError`** — a per-*request* error returned by handlers, mapped centrally
//!   to HTTP status + RFC 7807 `application/problem+json` (`ProblemDetail`).
//!   This is the `@ControllerAdvice` analogue (HLD-03 §2.1).

use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use serde::Serialize;

/// The RFC 7807 media type.
pub const PROBLEM_JSON: &str = "application/problem+json";

/// Failures assembling the web layer from the `#[controller]` graph.
#[derive(Debug, thiserror::Error)]
pub enum WebError {
    /// A handler injects a component (via `Inject<T>` / `#[inject]`) that is not
    /// registered — caught at startup, ADR-0011 §Decision.3. The component name
    /// is diagnostic (`std::any::type_name`), never a lookup key under TypeId-only
    /// DI (ADR-0008).
    #[error(
        "controller `{controller}` injects `{component}`, which is not registered as #[component]"
    )]
    UnregisteredInjection {
        controller: &'static str,
        component: &'static str,
    },
    /// A framework-owned config section bound, but a value cannot be turned
    /// into a valid web setting (bad header value, unparseable CORS origin, …).
    /// Startup fails instead of panicking at request time.
    #[error("invalid `{section}` configuration: {message}")]
    InvalidConfig {
        /// The config section (e.g. `security.cors`).
        section: &'static str,
        /// What is wrong with the value.
        message: String,
    },
}

/// A per-field validation failure (populated by `Validated<T>`, step 4).
#[derive(Debug, Clone, Serialize)]
pub struct FieldError {
    /// The offending field path.
    pub field: String,
    /// Human-readable message.
    pub message: String,
}

/// The framework-wide request error (HLD-03 §2.1). Handlers return
/// `Result<T, AppError>`; `IntoResponse` renders a `ProblemDetail`.
#[derive(Debug, thiserror::Error)]
pub enum AppError {
    /// 404 — a referenced resource does not exist.
    #[error("resource not found: {resource}")]
    NotFound {
        resource: String,
        detail: Option<String>,
    },

    /// 400 — request-body/query validation failed.
    #[error("validation failed")]
    Validation { errors: Vec<FieldError> },

    /// 409 — a state conflict (duplicate, version mismatch, …).
    #[error("conflict: {message}")]
    Conflict { message: String },

    /// 401 — unauthenticated.
    #[error("unauthorized")]
    Unauthorized,

    /// 403 — authenticated but not permitted.
    #[error("forbidden")]
    Forbidden,

    /// 502 — an upstream dependency failed.
    #[error("upstream dependency failed: {reason}")]
    Upstream { reason: String },

    /// 504 — the request did not finish within `server.request-timeout-ms`
    /// (ADR-0025).
    #[error("request timed out")]
    Timeout,

    /// 500 — opaque internal failure. The `anyhow` chain is logged, never
    /// exposed (HLD-03 §2.1; ADR-0013 no-secret-leak discipline).
    #[error("internal error")]
    Internal(#[from] anyhow::Error),
}

impl AppError {
    /// HTTP status for the variant (LLD-03 §5 mapping table).
    pub fn status(&self) -> StatusCode {
        match self {
            AppError::NotFound { .. } => StatusCode::NOT_FOUND,
            AppError::Validation { .. } => StatusCode::BAD_REQUEST,
            AppError::Conflict { .. } => StatusCode::CONFLICT,
            AppError::Unauthorized => StatusCode::UNAUTHORIZED,
            AppError::Forbidden => StatusCode::FORBIDDEN,
            AppError::Upstream { .. } => StatusCode::BAD_GATEWAY,
            AppError::Timeout => StatusCode::GATEWAY_TIMEOUT,
            AppError::Internal(_) => StatusCode::INTERNAL_SERVER_ERROR,
        }
    }

    /// Render the RFC 7807 body. Server-side failures sanitize the detail: the
    /// underlying `Internal` cause and any upstream message are logged, not
    /// leaked to the client.
    pub fn to_problem_detail(&self) -> ProblemDetail {
        let status = self.status().as_u16();
        match self {
            AppError::NotFound { resource, detail } => ProblemDetail {
                kind: "https://rust-boot.dev/errors/not-found",
                title: "Not Found",
                status,
                detail: Some(
                    detail
                        .clone()
                        .unwrap_or_else(|| format!("no such {resource}")),
                ),
                instance: None,
                errors: None,
            },
            AppError::Validation { errors } => ProblemDetail {
                kind: "https://rust-boot.dev/errors/validation",
                title: "Bad Request",
                status,
                detail: Some("request validation failed".into()),
                instance: None,
                errors: Some(errors.clone()),
            },
            AppError::Conflict { message } => ProblemDetail {
                kind: "https://rust-boot.dev/errors/conflict",
                title: "Conflict",
                status,
                detail: Some(message.clone()),
                instance: None,
                errors: None,
            },
            AppError::Unauthorized => ProblemDetail {
                kind: "https://rust-boot.dev/errors/unauthorized",
                title: "Unauthorized",
                status,
                detail: None,
                instance: None,
                errors: None,
            },
            AppError::Forbidden => ProblemDetail {
                kind: "https://rust-boot.dev/errors/forbidden",
                title: "Forbidden",
                status,
                detail: None,
                instance: None,
                errors: None,
            },
            AppError::Upstream { reason } => ProblemDetail {
                // 502: app-authored reason is surfaced (it is the developer's
                // message, not a leaked internal). Real causes are logged below.
                kind: "https://rust-boot.dev/errors/upstream",
                title: "Bad Gateway",
                status,
                detail: Some(reason.clone()),
                instance: None,
                errors: None,
            },
            AppError::Timeout => ProblemDetail {
                // The deadline is infrastructure policy, not a handler bug:
                // fixed detail, no internal state (ADR-0025).
                kind: "https://rust-boot.dev/errors/timeout",
                title: "Gateway Timeout",
                status,
                detail: Some("the request exceeded the server deadline".into()),
                instance: None,
                errors: None,
            },
            AppError::Internal(_) => ProblemDetail {
                // 500: opaque; never expose the anyhow chain (HLD-03 §2.1).
                kind: "https://rust-boot.dev/errors/internal",
                title: "Internal Server Error",
                status,
                detail: Some("an internal error occurred".into()),
                instance: None,
                errors: None,
            },
        }
    }
}

/// An RFC 7807 problem details document. `errors` is a rust-boot extension
/// member for validation.
#[derive(Debug, Serialize)]
pub struct ProblemDetail {
    /// A stable problem-type URI.
    #[serde(rename = "type")]
    pub kind: &'static str,
    /// Short, human-readable summary.
    pub title: &'static str,
    /// HTTP status code.
    pub status: u16,
    /// Human-readable explanation (sanitized for 5xx).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// A URI reference identifying this occurrence (reserved for correlation).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub instance: Option<String>,
    /// Field-level errors (validation).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub errors: Option<Vec<FieldError>>,
}

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        let status = self.status();
        // Log every failure an operator must see: 5xx (ours) and 400
        // (validation / malformed input). Auth/404 noise stays unlogged.
        if status.is_server_error() || status == StatusCode::BAD_REQUEST {
            tracing::error!(code = status.as_u16(), error = %self, "request failed");
        }
        let pd = self.to_problem_detail();
        let body = serde_json::to_vec(&pd).unwrap_or_else(|_| b"{}".to_vec());
        (status, [(header::CONTENT_TYPE, PROBLEM_JSON)], body).into_response()
    }
}

/// `Router::fallback` target: an unmatched path → 404 problem+json (LLD-03 §5;
/// method-not-allowed 405 is emitted by axum's method router).
pub async fn not_found_fallback() -> AppError {
    AppError::NotFound {
        resource: "route".into(),
        detail: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn not_found_maps_to_404_problem_json() {
        let err = AppError::NotFound {
            resource: "order".into(),
            detail: Some("order 42 missing".into()),
        };
        let resp = err.into_response();
        assert_eq!(resp.status(), StatusCode::NOT_FOUND);
        assert_eq!(
            resp.headers()
                .get(header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok()),
            Some(PROBLEM_JSON)
        );
    }

    #[test]
    fn internal_is_sanitized_not_leaked() {
        let err = AppError::Internal(anyhow::anyhow!("db password=hunter2 blew up"));
        let pd = err.to_problem_detail();
        assert_eq!(pd.status, 500);
        let detail = pd.detail.unwrap_or_default();
        assert!(
            !detail.contains("hunter2") && !detail.contains("db password"),
            "internal cause leaked to client: {detail}"
        );
    }

    #[test]
    fn validation_carries_field_errors() {
        let err = AppError::Validation {
            errors: vec![FieldError {
                field: "email".into(),
                message: "invalid".into(),
            }],
        };
        let pd = err.to_problem_detail();
        assert_eq!(pd.status, 400);
        assert!(pd.errors.is_some());
        let json = serde_json::to_string(&pd).unwrap();
        assert!(json.contains("\"email\""), "{json}");
    }

    #[tokio::test]
    async fn fallback_returns_404() {
        let resp = not_found_fallback().await.into_response();
        assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    }
}
