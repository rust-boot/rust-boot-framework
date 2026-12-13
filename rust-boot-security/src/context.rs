//! Request-local access to the authenticated [`Principal`] (ADR-0020
//! amendment) — the opt-in `SecurityContextHolder` analogue.
//!
//! The explicit path stays the default: a handler that needs identity takes the
//! [`Principal`] extractor, and a service that needs identity takes
//! `&Principal`. This module exists for the Spring-shaped alternative: the
//! authentication middleware scopes the principal around the rest of the
//! request, and a method-level
//! [`#[pre_authorize]`](https://docs.rs/rust-boot-macros) guard (or a service
//! that logs `subject()`) reads it without threading a parameter through every
//! signature.
//!
//! # Deliberately request-local
//!
//! This is a **separate** task-local, not a field on
//! [`RequestContext`](rust_boot_core::RequestContext) /
//! [`SecurityContext`](rust_boot_core::SecurityContext): those are propagated
//! across boundaries, and forwarding an identity outward is an explicit policy
//! decision (ADR-0006, ADR-0020 §2). Nothing here is carried by
//! [`BootTask::spawn`](rust_boot_core::BootTask::spawn) or a raw
//! `tokio::spawn`; a background task that needs the principal must receive it
//! as a value.
//!
//! # Failure is closed
//!
//! [`current_principal`] returns `None` outside an authenticated request, and
//! [`require_principal`] turns that into **401** (the same answer the
//! `Principal` extractor gives), never a panic.

use std::future::Future;

use rust_boot_web::AppError;

use crate::principal::Principal;

tokio::task_local! {
    /// The principal of the request currently being served on this task.
    static CURRENT_PRINCIPAL: Principal;
}

/// Run `future` with `principal` as the current task's principal.
///
/// Scoped like [`with_context`](rust_boot_core::with_context): the value is
/// visible to the future and everything it awaits, and is restored on exit.
/// The authentication middleware already does this around each request; call
/// it directly in tests or custom middleware:
///
/// ```ignore
/// with_principal(principal, async {
///     service.delete(1).await
/// }).await
/// ```
pub async fn with_principal<F>(principal: Principal, future: F) -> F::Output
where
    F: Future,
{
    CURRENT_PRINCIPAL.scope(principal, future).await
}

/// The current task's [`Principal`], or `None` outside an authenticated
/// request scope.
///
/// Returns a clone: a task-local accessor may not leak a reference past its
/// closure. [`Principal`] holds no credential material, so cloning is cheap
/// and safe.
#[must_use]
pub fn current_principal() -> Option<Principal> {
    CURRENT_PRINCIPAL.try_with(Clone::clone).ok()
}

/// The current task's [`Principal`], or **401** when there is none.
///
/// Used by the method-level `#[pre_authorize]` guard. A missing principal means
/// the method ran outside an authenticated request (a wiring mistake, or an
/// internal caller); 401 is the same safe answer the extractor gives, and it
/// never reveals which check failed.
pub fn require_principal() -> Result<Principal, AppError> {
    current_principal().ok_or(AppError::Unauthorized)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::principal::Role;

    fn principal(subject: &str, role: &str) -> Principal {
        Principal::new(subject, [Role::parse(role).unwrap()], [])
    }

    #[tokio::test]
    async fn none_outside_scope() {
        assert!(current_principal().is_none());
        assert!(matches!(require_principal(), Err(AppError::Unauthorized)));
    }

    #[tokio::test]
    async fn with_principal_scopes_and_restores() {
        with_principal(principal("u1", "acme-user"), async {
            let current = current_principal().expect("inside scope");
            assert_eq!(current.subject(), "u1");
            assert!(current.has_role("acme-user"));
            require_principal().expect("inside scope");
        })
        .await;
        assert!(current_principal().is_none(), "scope must not leak");
    }

    #[tokio::test]
    async fn nested_scopes_restore_the_outer_principal() {
        with_principal(principal("outer", "acme-user"), async {
            with_principal(principal("inner", "acme-admin"), async {
                assert_eq!(current_principal().unwrap().subject(), "inner");
            })
            .await;
            assert_eq!(current_principal().unwrap().subject(), "outer");
        })
        .await;
    }

    /// The same guarantee as the request context (ADR-0009): raw `tokio::spawn`
    /// does not inherit the principal, so identity cannot leak into background
    /// work by accident.
    #[tokio::test]
    async fn raw_spawn_does_not_inherit_the_principal() {
        with_principal(principal("u1", "acme-user"), async {
            let seen = tokio::spawn(async { current_principal().map(|p| p.subject().to_owned()) })
                .await
                .expect("child task completes");
            assert!(seen.is_none(), "raw spawn must NOT see the principal");
        })
        .await;
    }
}
