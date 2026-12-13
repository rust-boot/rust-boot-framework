//! Every `#[controller]` in the demo: hello + validated POST (increment 5),
//! the transactional orders flow (6a), the bearer extraction routes (9), and
//! the outbound propagation route (7/11).

use anyhow::Context as _;
use axum::extract::Path;
use axum::http::StatusCode;
use axum::Json;
use rust_boot_data::CrudRepo;
use rust_boot_data_seaorm::SeaTx;
use rust_boot_framework::controller;
use rust_boot_web::prelude::*;
use sea_orm::ActiveValue::{NotSet, Set};
use sea_orm::{DatabaseConnection, DbErr, EntityTrait};

use crate::app::{Clock, Greeter, Message};
use crate::model::{audit, orders};

#[derive(Debug, serde::Deserialize, validator::Validate)]
pub struct CreateReq {
    #[validate(length(min = 1))]
    pub name: String,
}

pub struct HelloController;

#[controller("/hello")]
impl HelloController {
    /// Concrete injection (`Inject<Greeter>`) + a path variable.
    #[get("/{name}")]
    async fn greet(name: Path<String>, svc: Inject<Greeter>) -> Result<Json<Message>, AppError> {
        Ok(Json(Message {
            text: svc.greet(&name),
        }))
    }

    /// Trait-object injection (`Inject<dyn Clock>`, ADR-0019) + a validated
    /// JSON body (typed 400 `ProblemDetail` on invalid input). The body
    /// extractor is last (axum: the only `FromRequest` must be last).
    #[post("")]
    async fn create(
        clock: Inject<dyn Clock + Send + Sync>,
        Validated(Json(req)): Validated<Json<CreateReq>>,
    ) -> Result<(StatusCode, Json<Message>), AppError> {
        Ok((
            StatusCode::CREATED,
            Json(Message {
                text: format!("created '{}' via {}", req.name, clock.label()),
            }),
        ))
    }

    /// Exercises the `problem+json` error path explicitly.
    #[get("/missing")]
    async fn missing() -> Result<Json<Message>, AppError> {
        Err(AppError::NotFound {
            resource: "greeting".into(),
            detail: None,
        })
    }
}

#[derive(Debug, serde::Deserialize, validator::Validate)]
pub struct NewOrder {
    #[validate(length(min = 1))]
    pub customer: String,
    #[validate(range(min = 1))]
    pub qty: i32,
}

/// Wrap a native driver failure as the opaque 500 variant (chain is logged,
/// never exposed — ADR-0013 discipline).
fn internal(ctx: &'static str, e: DbErr) -> AppError {
    AppError::Internal(anyhow::Error::new(e).context(ctx))
}

pub struct OrdersController;

#[controller("/orders")]
impl OrdersController {
    /// Reads through the ADR-0019 trait-object seam: the app registered a
    /// `SeaCrudRepo` as `Arc<dyn CrudRepo<…>>`, so tests could swap a mock
    /// without touching this handler.
    #[get("")]
    async fn list(
        repo: Inject<dyn CrudRepo<orders::Model, Id = i32, Error = DbErr> + Send + Sync>,
    ) -> Result<Json<Vec<orders::Model>>, AppError> {
        let rows = repo
            .list(50, 0)
            .await
            .map_err(|e| internal("orders.list", e))?;
        Ok(Json(rows))
    }

    /// The transaction guard (ADR-0002) is the API: `SeaTx` owns the native
    /// SeaORM transaction; two statements share one scope; a business
    /// rejection returns before `commit`, so the guard's `Drop` rolls both
    /// inserts back — check `/orders` afterwards to see neither landed.
    #[post("")]
    async fn place(
        db: Inject<DatabaseConnection>,
        Validated(Json(req)): Validated<Json<NewOrder>>,
    ) -> Result<(StatusCode, Json<orders::Model>), AppError> {
        let mut tx = SeaTx::begin(&db)
            .await
            .map_err(|e| internal("orders.begin", e))?;

        // Event inside the http_request span: the fmt layer renders the span
        // context (correlation/trace ids) on this line — the log correlation
        // payoff of the Increment 8 pipeline.
        tracing::info!(customer = %req.customer, qty = req.qty, "order accepted");

        let inserted = orders::Entity::insert(orders::ActiveModel {
            id: NotSet,
            customer: Set(req.customer.clone()),
            qty: Set(req.qty),
        })
        .exec(tx.executor())
        .await
        .map_err(|e| internal("orders.insert", e))?;

        audit::Entity::insert(audit::ActiveModel {
            id: NotSet,
            note: Set(format!("order {} placed", inserted.last_insert_id)),
        })
        .exec(tx.executor())
        .await
        .map_err(|e| internal("orders.audit", e))?;

        if req.qty > 100 {
            // Early return: tx drops uncommitted ⇒ rollback of BOTH rows.
            return Err(AppError::Conflict {
                message: format!("qty {} exceeds limit — transaction rolled back", req.qty),
            });
        }

        let id = inserted.last_insert_id;
        tx.commit()
            .await
            .map_err(|e| internal("orders.commit", e))?;

        let placed = orders::Entity::find_by_id(id)
            .one(&*db) // explicit deref: generic C would otherwise infer Inject
            .await
            .map_err(|e| internal("orders.readback", e))?
            .context("order vanished after commit")
            .map_err(AppError::Internal)?;

        Ok((StatusCode::CREATED, Json(placed)))
    }
}

// ---- Increment 9: auth extraction primitives (bearer, HLD-01 N5 thin) --------

pub struct AdminController;

#[controller("/admin")]
impl AdminController {
    /// Unauthenticated — present for contrast with the guarded routes below.
    #[get("/public")]
    async fn public() -> Result<Json<Message>, AppError> {
        Ok(Json(Message {
            text: "public".into(),
        }))
    }

    /// `RequireAuth`: 401 unless *some* `Authorization` is present.
    /// Scheme-agnostic — presence, not validity (HLD-01 N5: the framework
    /// validates nothing).
    #[get("/any")]
    async fn any(_auth: rust_boot_security::RequireAuth) -> Result<Json<Message>, AppError> {
        Ok(Json(Message {
            text: "a credential is present".into(),
        }))
    }

    /// `CurrentUser`: requires a well-formed `Authorization: Bearer <token>`,
    /// else 401. The token is a `SecretString` — this handler deliberately
    /// echoes only the non-secret scheme word, never the credential
    /// (ADR-0013). A real app would pass `user.bearer().token()` to whatever
    /// actually validates it; rust-boot stops at extraction.
    #[get("/secret")]
    async fn secret(user: rust_boot_security::CurrentUser) -> Result<Json<Message>, AppError> {
        Ok(Json(Message {
            text: format!("authenticated via {} scheme", user.scheme_hint()),
        }))
    }
}

// ---- Increment 7: outbound HTTP through the propagation pipeline ------------

/// Concrete-string component so handlers don't re-derive the backend's
/// ephemeral address.
#[derive(Clone)]
pub struct BackendUrl(pub String);

pub struct PropagateController;

#[controller("/propagate")]
impl PropagateController {
    /// Zero-plumbing propagation: `client.get(…).send()` picks up the
    /// ambient `RequestContext` (established by `ContextLayer` for this
    /// very inbound request) and injects correlation/trace — and the
    /// bearer, because the backend's host is allow-listed in the config.
    #[get("")]
    async fn whoami(
        client: Inject<rust_boot_http_client::BootHttpClient>,
        url: Inject<BackendUrl>,
    ) -> Result<Json<serde_json::Value>, AppError> {
        let resp = client
            .get(format!("{}/whoami", url.0 .0)) // Inject → Arc → BackendUrl.0
            .send()
            .await
            .map_err(|e| AppError::Upstream {
                reason: e.to_string(),
            })?;
        resp.json::<serde_json::Value>()
            .await
            .map(Json)
            .map_err(|e| AppError::Upstream {
                reason: e.to_string(),
            })
    }
}

/// CGU anchor — the `#[controller]` descriptors for all four controllers live in
/// this module's object file, and nothing else in the crate references them
/// (see [`crate::pin_registrations`], LLD-02 §2.4). Naming each type keeps the
/// dependency explicit rather than trusting CGU-splitting behaviour: a
/// cross-module reference to `pin` pulls this object file, and `#[used]` on the
/// descriptors keeps the slice entries once it is loaded.
pub(crate) fn pin() {
    use std::any::TypeId;
    std::hint::black_box((
        TypeId::of::<HelloController>(),
        TypeId::of::<OrdersController>(),
        TypeId::of::<AdminController>(),
        TypeId::of::<PropagateController>(),
    ));
}
