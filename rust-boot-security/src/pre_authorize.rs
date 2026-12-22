//! Handler-level `#[pre_authorize("…")]` support: a tiny typed rule set and
//! one axum middleware (ADR-0020 §3).
//!
//! `#[controller]` parses the annotation at compile time into a [`Requirement`]
//! and attaches [`authorize`] as a per-route `route_layer`
//! (`axum::routing::MethodRouter::route_layer`). The guard is *authorization*
//! only: it expects a [`Principal`] inserted by
//! [`require_authenticated`](crate::middleware::require_authenticated), and maps
//! "no principal" to **401** and "principal lacks the grant" to **403** —
//! authentication and authorization stay separate, exactly as ADR-0020
//! requires.
//!
//! The predicate is deliberately **not** interpreted at runtime: only the forms
//! `#[controller]` knows how to parse reach this type, so an unknown predicate
//! or a malformed role list fails the build instead of becoming a runtime 500.
//! This is the sugar the docs had reserved ("a `#[pre_authorize]` body-rewrite
//! macro … needs its own decision", LLD-09 §7), implemented on the router
//! rather than by rewriting handler bodies.

use axum::extract::{Request, State};
use axum::middleware::Next;
use axum::response::Response;
use rust_boot_web::AppError;

use crate::principal::Principal;

/// A compile-time-checked authorization requirement for one handler.
///
/// Produced by `#[pre_authorize(...)]`:
///
/// | Annotation | Requirement |
/// |---|---|
/// | `isAuthenticated()` | [`Requirement::Authenticated`] |
/// | `hasRole('x')` / `hasAnyRole('x', 'y')` | [`Requirement::AnyRole`] |
/// | `hasAuthority('x')` / `hasAnyAuthority('x', 'y')` | [`Requirement::AnyAuthority`] |
///
/// `ro` in the role lists uses the same normalization as
/// [`Principal::has_any_role`] (`ROLE_`/`SCOPE_` stripped, whitespace trimmed),
/// so `"ROLE_acme-user"` and `"acme-user"` are equivalent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Requirement {
    /// A [`Principal`] must be present. Presence is checked by [`authorize`]
    /// before this method runs, so the check itself always passes.
    Authenticated,
    /// The principal must hold at least one of these roles.
    AnyRole(&'static [&'static str]),
    /// The principal must hold at least one of these authorities/scopes.
    AnyAuthority(&'static [&'static str]),
}

impl Requirement {
    /// Stable short name for audit/diagnostic fields.
    #[must_use]
    pub fn kind(self) -> &'static str {
        match self {
            Self::Authenticated => "authenticated",
            Self::AnyRole(_) => "role",
            Self::AnyAuthority(_) => "authority",
        }
    }

    /// Check an authenticated principal against this requirement.
    ///
    /// Returns [`AppError::Forbidden`] (403) when the grant is absent. The
    /// caller is responsible for the 401 case (a missing principal).
    pub fn check(self, principal: &Principal) -> Result<(), AppError> {
        let granted = match self {
            Self::Authenticated => true,
            Self::AnyRole(roles) => principal.has_any_role(roles),
            Self::AnyAuthority(authorities) => principal.has_any_authority(authorities),
        };
        if granted {
            Ok(())
        } else {
            Err(AppError::Forbidden)
        }
    }
}

/// Per-route authorization middleware emitted by `#[controller]` for a
/// `#[pre_authorize(...)]` handler.
///
/// It runs **before** the handler and before body extraction, so an
/// unauthorized request is rejected without deserializing the body. It does not
/// authenticate: mount [`require_authenticated`](crate::middleware::require_authenticated)
/// on the surrounding router (or route group) so a [`Principal`] is present.
pub async fn authorize(
    State(rule): State<Requirement>,
    req: Request,
    next: Next,
) -> Result<Response, AppError> {
    let principal = match req.extensions().get::<Principal>() {
        Some(principal) => principal,
        None => {
            crate::audit::authentication_failed(&crate::AuthError::Missing);
            return Err(AppError::Unauthorized);
        }
    };
    if let Err(error) = rule.check(principal) {
        crate::audit::authorization_denied(rule.kind(), Some(principal.subject()));
        return Err(error);
    }
    Ok(next.run(req).await)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::principal::Role;
    use axum::http::StatusCode;

    fn principal(roles: &[&str], authorities: &[&str]) -> Principal {
        Principal::new(
            "u1",
            roles.iter().map(|r| Role::parse(r).unwrap()),
            authorities.iter().map(|a| Role::parse(a).unwrap()),
        )
    }

    fn status(rule: Requirement, principal: &Principal) -> Option<StatusCode> {
        rule.check(principal).err().map(|e| e.status())
    }

    #[test]
    fn authenticated_passes_with_a_principal() {
        // Presence is enforced by `authorize`; `check` itself is always Ok.
        assert!(Requirement::Authenticated
            .check(&principal(&[], &[]))
            .is_ok());
    }

    #[test]
    fn any_role_allows_a_matching_role_and_rejects_others() {
        let user = principal(&["acme-user"], &[]);
        assert!(Requirement::AnyRole(&["acme-user", "acme-admin"])
            .check(&user)
            .is_ok());
        assert_eq!(
            status(Requirement::AnyRole(&["acme-user", "acme-admin"]), &user),
            None
        );

        let other = principal(&["data-admin"], &[]);
        assert_eq!(
            status(Requirement::AnyRole(&["acme-user", "acme-admin"]), &other),
            Some(StatusCode::FORBIDDEN)
        );
    }

    #[test]
    fn any_role_normalizes_the_annotation_side_like_the_principal() {
        let user = principal(&["acme-user"], &[]);
        assert!(Requirement::AnyRole(&["ROLE_acme-user"])
            .check(&user)
            .is_ok());
    }

    #[test]
    fn roles_and_authorities_do_not_leak_into_each_other() {
        let user = principal(&["acme-user"], &["orders:read"]);
        assert_eq!(
            status(Requirement::AnyRole(&["orders:read"]), &user),
            Some(StatusCode::FORBIDDEN)
        );
        assert!(Requirement::AnyAuthority(&["orders:read"])
            .check(&user)
            .is_ok());
        assert_eq!(
            status(Requirement::AnyAuthority(&["acme-user"]), &user),
            Some(StatusCode::FORBIDDEN)
        );
    }

    #[test]
    fn empty_role_list_matches_nothing() {
        assert_eq!(
            status(Requirement::AnyRole(&[]), &principal(&["acme-user"], &[])),
            Some(StatusCode::FORBIDDEN)
        );
    }
}
