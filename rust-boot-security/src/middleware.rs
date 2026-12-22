//! Axum middleware that runs an [`Authenticator`] and publishes the resulting
//! [`Principal`](crate::Principal) to request extensions (ADR-0020).
//!
//! Mount it per route group, like a Spring security filter chain entry:
//!
//! ```ignore
//! use axum::{middleware, Router, routing::get};
//! use std::sync::Arc;
//!
//! let acme = Router::new()
//!     .route("/orders", get(list_orders))
//!     .route_layer(middleware::from_fn_with_state(
//!         authenticator, // Arc<dyn Authenticator>
//!         rust_boot_security::middleware::require_authenticated,
//!     ));
//! ```
//!
//! `route_layer` (not `layer`) is deliberate: an unmatched route should stay a
//! 404, not become a 401.

use std::sync::Arc;

use axum::extract::{Request, State};
use axum::middleware::Next;
use axum::response::Response;
use rust_boot_web::AppError;

use crate::Authenticator;

#[cfg(feature = "session")]
pub use crate::csrf::require_csrf;

/// Authenticate the request, insert the [`Principal`](crate::Principal), and continue.
///
/// `AuthError` converts to [`AppError::Unauthorized`] (401, RFC 7807). The
/// handler is never reached on failure, so it cannot accidentally run with a
/// half-populated extension. Authorization (roles) is *not* checked here —
/// mount [`RequireAnyRole`](crate::RequireAnyRole) on the handlers that need
/// it, keeping authentication (401) and authorization (403) separate.
pub async fn require_authenticated(
    State(authenticator): State<Arc<dyn Authenticator>>,
    mut req: Request,
    next: Next,
) -> Result<Response, AppError> {
    let principal = match authenticator.authenticate(req.headers()).await {
        Ok(principal) => principal,
        Err(error) => {
            // Structured audit before the generic 401: the reason is the
            // typed error's stable code, never credential material.
            crate::audit::authentication_failed(&error);
            return Err(error.into());
        }
    };
    req.extensions_mut().insert(principal.clone());
    // Also scope the principal request-locally for opt-in method guards and
    // services that read identity without a parameter. Not propagated
    // outbound (ADR-0020 amendment).
    Ok(crate::with_principal(principal, next.run(req)).await)
}
