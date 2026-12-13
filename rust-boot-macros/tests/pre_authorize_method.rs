//! `#[pre_authorize]` as a method-level body guard: the same DSL as the
//! `#[controller]` route attribute, checked against the request-local
//! principal instead of a route layer. No HTTP involved.

use rust_boot_macros::pre_authorize;
use rust_boot_security::{with_principal, Principal, Role};
use rust_boot_web::{controller, AppError};

fn principal(roles: &[&str]) -> Principal {
    Principal::new("u1", roles.iter().map(|r| Role::parse(r).unwrap()), [])
}

struct ItemService;

impl ItemService {
    #[pre_authorize("hasAnyRole('acme-user', 'acme-admin')")]
    async fn find_all(&self) -> Result<&'static str, AppError> {
        Ok("items")
    }

    #[pre_authorize("hasRole('acme-admin')")]
    async fn delete(&self, id: i64) -> Result<i64, AppError> {
        Ok(id)
    }
}

#[tokio::test]
async fn guard_is_401_without_a_principal() {
    let svc = ItemService;
    assert!(matches!(svc.find_all().await, Err(AppError::Unauthorized)));
}

#[tokio::test]
async fn guard_is_403_without_the_grant() {
    let svc = ItemService;
    let err = with_principal(principal(&["acme-user"]), async { svc.delete(1).await })
        .await
        .expect_err("delete needs acme-admin");
    assert!(matches!(err, AppError::Forbidden));
}

#[tokio::test]
async fn guard_allows_a_matching_grant() {
    let svc = ItemService;

    let listed = with_principal(principal(&["acme-user"]), async { svc.find_all().await }).await;
    assert_eq!(listed.expect("acme-user may list"), "items");

    let deleted = with_principal(principal(&["ROLE_acme-admin"]), async {
        svc.delete(7).await
    })
    .await;
    assert_eq!(deleted.expect("acme-admin may delete"), 7);
}

/// Inside a `#[controller]`, a `#[pre_authorize]` on a *non-route* method is
/// not consumed by the controller macro; it stays and expands as the same body
/// guard (e.g. a private helper).
struct HelperController;

#[controller("/helper")]
impl HelperController {
    #[get("/ping")]
    async fn ping() -> &'static str {
        "pong"
    }

    #[pre_authorize("hasRole('acme-admin')")]
    async fn guarded() -> Result<(), AppError> {
        Ok(())
    }
}

#[tokio::test]
async fn controller_non_route_guard_is_a_body_guard() {
    assert!(matches!(
        HelperController::guarded().await,
        Err(AppError::Unauthorized)
    ));

    let denied = with_principal(principal(&["acme-user"]), async {
        HelperController::guarded().await
    })
    .await;
    assert!(matches!(denied, Err(AppError::Forbidden)));

    with_principal(principal(&["acme-admin"]), async {
        HelperController::guarded().await
    })
    .await
    .expect("acme-admin passes the helper guard");
}
