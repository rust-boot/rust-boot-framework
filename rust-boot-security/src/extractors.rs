//! Axum extractors for credentials ([`RequireAuth`], [`CurrentUser`]) and
//! authenticated identities ([`Principal`], [`RequireAnyRole`]).
//!
//! [`RequireAuth`] and [`CurrentUser`] read the raw credential extracted into
//! `RequestContext::security()` by `rust-boot-web`'s `ContextLayer` without
//! validating tokens. For verified authentication and role-based access
//! control, mount [`middleware::require_authenticated`](crate::middleware::require_authenticated)
//! and extract [`Principal`] or [`RequireAnyRole`] (or annotate routes with
//! `#[pre_authorize("…")]`).

use axum::extract::FromRequestParts;
use axum::http::request::Parts;
use rust_boot_core::context::current_context;
use rust_boot_web::AppError;

use crate::bearer::Bearer;
use crate::principal::Principal;

/// A *presence* guard extractor: resolves to `RequireAuth` iff the request
/// carried an `Authorization` value at all. Scheme-agnostic — it does not
/// require (or parse) a bearer; use [`CurrentUser`] for that.
///
/// Returns 401 (`AppError::Unauthorized`, RFC 7807 body) when no credential
/// is present. Typical use as an extra argument to force authentication on a
/// route:
///
/// ```ignore
/// #[get("/admin")]
/// async fn admin(_auth: RequireAuth) -> Result<Json<Msg>, AppError> { /* … */ }
/// ```
pub struct RequireAuth;

impl<S> FromRequestParts<S> for RequireAuth
where
    S: Send + Sync,
{
    type Rejection = AppError;

    async fn from_request_parts(_parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        let present = current_context()
            .map(|ctx| ctx.security().authorization().is_some())
            .unwrap_or(false);
        if present {
            Ok(RequireAuth)
        } else {
            Err(AppError::Unauthorized)
        }
    }
}

/// The bearer credential extractor: parses the request's
/// `Authorization: Bearer <token>` into a [`CurrentUser`] wrapping a
/// [`Bearer`].
///
/// Returns 401 when the credential is missing, uses a non-bearer scheme, or
/// is malformed — with **no** credential material in the error body.
/// Despite the Spring-flavoured name, this extracts the raw *credential*
/// rather than a verified identity; use [`Principal`] (backed by
/// [`require_authenticated`](crate::middleware::require_authenticated)) when you
/// need an authenticated subject and roles.
///
/// ```ignore
/// #[get("/whoami")]
/// async fn whoami(user: CurrentUser) -> Result<Json<String>, AppError> {
///     Ok(Json(user.scheme_hint().to_owned())) // scheme only — token never serialized
/// }
/// ```
pub struct CurrentUser(pub Bearer);

impl CurrentUser {
    /// The parsed bearer.
    #[must_use]
    pub fn bearer(&self) -> &Bearer {
        &self.0
    }

    /// A non-secret hint for diagnostics: always the scheme word. Provided so
    /// handlers have something safe to log without touching [`Bearer::token`]
    /// (ADR-0013).
    #[must_use]
    pub fn scheme_hint(&self) -> &str {
        self.0.scheme()
    }
}

impl<S> FromRequestParts<S> for CurrentUser
where
    S: Send + Sync,
{
    type Rejection = AppError;

    async fn from_request_parts(_parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        // Clone the SecretString out of the short-lived context Arc, then
        // parse. (SecretString's Clone copies the secret in memory; the
        // discipline ADR-0013 relies on is that it is never Debug/serialized
        // — see the finding in the increment-9 plan.)
        let raw = current_context()
            .and_then(|ctx| ctx.security().authorization().cloned())
            .ok_or(AppError::Unauthorized)?;
        Bearer::from_authorization(&raw)
            .map(CurrentUser)
            .map_err(|_| AppError::Unauthorized)
    }
}

/// The authenticated principal, as inserted into request extensions by the
/// authentication middleware (ADR-0020).
///
/// Rejects with 401 when no principal is present — that means the route was
/// not mounted behind
/// [`require_authenticated`](crate::middleware::require_authenticated), which
/// is a wiring mistake, but 401 (not 500) is still the safe answer because the
/// request was not authenticated.
///
/// ```ignore
/// #[get("/whoami")]
/// async fn whoami(user: Principal) -> Result<Json<String>, AppError> {
///     Ok(Json(user.subject().to_owned()))
/// }
/// ```
impl<S> FromRequestParts<S> for Principal
where
    S: Send + Sync,
{
    type Rejection = AppError;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        parts
            .extensions
            .get::<Principal>()
            .cloned()
            .ok_or(AppError::Unauthorized)
    }
}

/// A compile-time role set used by [`RequireAnyRole`].
///
/// Define one marker per route group:
///
/// ```ignore
/// pub struct AcmeAccess;
/// impl RoleSet for AcmeAccess {
///     const ROLES: &'static [&'static str] = &["acme-user", "acme-admin"];
/// }
/// ```
pub trait RoleSet {
    /// Roles that grant access (any one is sufficient).
    const ROLES: &'static [&'static str];
}

/// A role-requirement extractor: resolves iff the request's [`Principal`]
/// holds at least one role in `R::ROLES`.
///
/// This is the typed equivalent of
/// `@PreAuthorize("hasAnyRole('a', 'b')")` for a single handler: the check is
/// visible in the signature and runs before the handler body. Missing
/// authentication → 401; authenticated but unauthorized → 403.
///
/// ```text
/// #[get("/acme/orders")]
/// async fn list_orders(_: RequireAnyRole<AcmeAccess>) -> Result<Json<Vec<Order>>, AppError> { … }
/// ```
pub struct RequireAnyRole<R>(std::marker::PhantomData<R>);

impl<S, R> FromRequestParts<S> for RequireAnyRole<R>
where
    S: Send + Sync,
    R: RoleSet + Send + Sync + 'static,
{
    type Rejection = AppError;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        let Some(principal) = parts.extensions.get::<Principal>() else {
            crate::audit::authentication_failed(&crate::AuthError::Missing);
            return Err(AppError::Unauthorized);
        };
        if R::ROLES.iter().any(|role| principal.has_role(role)) {
            Ok(RequireAnyRole(std::marker::PhantomData))
        } else {
            crate::audit::authorization_denied("role", Some(principal.subject()));
            Err(AppError::Forbidden)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::principal::Role;
    use rust_boot_core::context::{secret_string, RequestContext};
    use std::sync::Arc;

    fn ctx_with_auth(header: Option<&str>) -> Arc<RequestContext> {
        let mut b = RequestContext::builder();
        if let Some(h) = header {
            b = b.authorization(secret_string(h));
        }
        Arc::new(b.build())
    }

    async fn run_extractors(
        auth: Option<&str>,
    ) -> (bool, Result<(), AppError>, Result<String, AppError>) {
        // Drive the extractors by establishing the task-local context the
        // propagator would have produced, then calling them directly (no
        // router needed — Parts/state are ignored by these extractors).
        let ctx = ctx_with_auth(auth);
        let (require_ok, current_scheme) = rust_boot_core::with_context(ctx, async {
            let mut parts = axum::http::Request::builder()
                .body(())
                .unwrap()
                .into_parts()
                .0;
            let state = &();
            let r = RequireAuth::from_request_parts(&mut parts, state)
                .await
                .is_ok();
            let c = CurrentUser::from_request_parts(&mut parts, state)
                .await
                .map(|u| u.scheme_hint().to_owned());
            (r, c)
        })
        .await;
        (require_ok, Ok(()), current_scheme)
    }

    #[tokio::test]
    async fn require_auth_present_with_any_scheme() {
        // presence, not validity: even Basic satisfies RequireAuth
        let (present, _, _) = run_extractors(Some("Basic dXNlcjpwYXNz")).await;
        assert!(present);
    }

    #[tokio::test]
    async fn require_auth_absent_is_401() {
        let (present, _, _) = run_extractors(None).await;
        assert!(!present);
    }

    #[tokio::test]
    async fn current_user_yields_bearer_scheme() {
        let (_, _, cur) = run_extractors(Some("Bearer tok123")).await;
        assert_eq!(cur.unwrap(), "bearer");
    }

    #[tokio::test]
    async fn current_user_rejects_non_bearer() {
        let (_, _, cur) = run_extractors(Some("Basic dXNlcjpwYXNz")).await;
        assert!(matches!(cur, Err(AppError::Unauthorized)));
    }

    #[tokio::test]
    async fn current_user_absent_is_unauthorized() {
        let (_, _, cur) = run_extractors(None).await;
        assert!(matches!(cur, Err(AppError::Unauthorized)));
    }

    #[tokio::test]
    async fn token_never_in_rejection_body() {
        // A malformed bearer must 401 without leaking the value.
        use axum::response::IntoResponse;
        let ctx = ctx_with_auth(Some("Bearer   "));
        rust_boot_core::with_context(ctx, async {
            let mut parts = axum::http::Request::builder()
                .body(())
                .unwrap()
                .into_parts()
                .0;
            let err = match CurrentUser::from_request_parts(&mut parts, &()).await {
                Err(e) => e,
                Ok(_) => panic!("malformed bearer must reject"),
            };
            let resp = err.into_response();
            let body = to_bytes(resp).await;
            assert!(!body.contains("Bearer"), "{body}");
        })
        .await;
    }

    #[tokio::test]
    async fn principal_extractor_requires_authentication() {
        let mut parts = parts_with(None);
        assert!(matches!(
            Principal::from_request_parts(&mut parts, &()).await,
            Err(AppError::Unauthorized)
        ));

        let mut parts = parts_with(Some(Principal::new(
            "u1",
            [Role::parse("acme-user").unwrap()],
            [],
        )));
        let principal = Principal::from_request_parts(&mut parts, &())
            .await
            .unwrap();
        assert_eq!(principal.subject(), "u1");
    }

    #[tokio::test]
    async fn require_any_role_is_401_without_auth_and_403_without_the_role() {
        let mut parts = parts_with(None);
        assert!(matches!(
            RequireAnyRole::<AcmeAccess>::from_request_parts(&mut parts, &()).await,
            Err(AppError::Unauthorized)
        ));

        let mut parts = parts_with(Some(Principal::new(
            "u1",
            [Role::parse("data-admin").unwrap()],
            [],
        )));
        assert!(matches!(
            RequireAnyRole::<AcmeAccess>::from_request_parts(&mut parts, &()).await,
            Err(AppError::Forbidden)
        ));

        let mut parts = parts_with(Some(Principal::new(
            "u1",
            [Role::parse("ROLE_acme-admin").unwrap()],
            [],
        )));
        assert!(
            RequireAnyRole::<AcmeAccess>::from_request_parts(&mut parts, &())
                .await
                .is_ok()
        );
    }

    struct AcmeAccess;
    impl RoleSet for AcmeAccess {
        const ROLES: &'static [&'static str] = &["acme-user", "acme-admin"];
    }

    fn parts_with(principal: Option<Principal>) -> axum::http::request::Parts {
        let (mut parts, _) = axum::http::Request::builder()
            .body(())
            .unwrap()
            .into_parts();
        if let Some(principal) = principal {
            parts.extensions.insert(principal);
        }
        parts
    }

    async fn to_bytes(resp: axum::response::Response) -> String {
        let bytes = axum::body::to_bytes(resp.into_body(), 1024).await.unwrap();
        String::from_utf8_lossy(&bytes).into_owned()
    }
}
