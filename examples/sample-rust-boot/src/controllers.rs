//! All HTTP controllers.
//!
//! Every route carries the Spring-shaped `#[pre_authorize]` guard, and the
//! services re-check the same grant. Authentication (401) is provided by the
//! `require_authenticated` middleware mounted around this router in `lib.rs`.

use axum::extract::Path;
use axum::http::StatusCode;
use axum::Json;
use chrono::{DateTime, SecondsFormat, Utc};
use rust_boot_framework::controller;
use rust_boot_security::{CurrentUser, Principal};
use rust_boot_web::prelude::*;

use crate::auth::decode_claims;
use crate::dto::{ItemRequest, ItemResponse};
use crate::service::{DownstreamService, ItemService};

/// Log a handler failure at ERROR (with the span prefix: correlation/trace
/// ids from the `http_request` span) and pass it through unchanged.
fn failed(handler: &'static str, error: AppError) -> AppError {
    tracing::error!(handler, error = %error, "request failed");
    error
}

pub struct ItemController;

#[controller("/api/items")]
impl ItemController {
    #[get("")]
    #[pre_authorize("hasAnyRole('acme-user', 'acme-admin')")]
    async fn list(svc: Inject<ItemService>) -> Result<Json<Vec<ItemResponse>>, AppError> {
        tracing::info!(handler = "ItemController::list", "handling request");
        let items = svc
            .find_all()
            .await
            .map_err(|e| failed("ItemController::list", e))?;
        Ok(Json(items.into_iter().map(ItemResponse::from).collect()))
    }

    #[get("/{id}")]
    #[pre_authorize("hasAnyRole('acme-user', 'acme-admin')")]
    async fn get(id: Path<i64>, svc: Inject<ItemService>) -> Result<Json<ItemResponse>, AppError> {
        tracing::info!(
            handler = "ItemController::get",
            id = id.0,
            "handling request"
        );
        let item = svc
            .find_by_id(id.0)
            .await
            .map_err(|e| failed("ItemController::get", e))?;
        Ok(Json(ItemResponse::from(item)))
    }

    #[post("")]
    #[pre_authorize("hasAnyRole('acme-user', 'acme-admin')")]
    async fn create(
        svc: Inject<ItemService>,
        Validated(Json(request)): Validated<Json<ItemRequest>>,
    ) -> Result<(StatusCode, Json<ItemResponse>), AppError> {
        tracing::info!(
            handler = "ItemController::create",
            name = %request.name,
            "handling request"
        );
        let item = svc
            .create(request)
            .await
            .map_err(|e| failed("ItemController::create", e))?;
        Ok((StatusCode::CREATED, Json(ItemResponse::from(item))))
    }

    #[put("/{id}")]
    #[pre_authorize("hasAnyRole('acme-user', 'acme-admin')")]
    async fn update(
        id: Path<i64>,
        svc: Inject<ItemService>,
        Validated(Json(request)): Validated<Json<ItemRequest>>,
    ) -> Result<Json<ItemResponse>, AppError> {
        tracing::info!(
            handler = "ItemController::update",
            id = id.0,
            name = %request.name,
            "handling request"
        );
        let item = svc
            .update(id.0, request)
            .await
            .map_err(|e| failed("ItemController::update", e))?;
        Ok(Json(ItemResponse::from(item)))
    }

    #[delete("/{id}")]
    #[pre_authorize("hasRole('acme-admin')")]
    async fn delete(id: Path<i64>, svc: Inject<ItemService>) -> Result<StatusCode, AppError> {
        tracing::info!(
            handler = "ItemController::delete",
            id = id.0,
            "handling request"
        );
        svc.delete(id.0)
            .await
            .map_err(|e| failed("ItemController::delete", e))?;
        Ok(StatusCode::NO_CONTENT)
    }
}

pub struct DownstreamController;

#[controller("/api/downstream")]
impl DownstreamController {
    #[get("/jwt/messages")]
    #[pre_authorize("hasAnyRole('acme-user', 'acme-admin')")]
    async fn jwt_messages(
        svc: Inject<DownstreamService>,
    ) -> Result<Json<serde_json::Value>, AppError> {
        tracing::info!(
            handler = "DownstreamController::jwt_messages",
            "handling request"
        );
        let body = svc
            .call_jwt()
            .await
            .map_err(|e| failed("DownstreamController::jwt_messages", e))?;
        Ok(Json(body))
    }

    #[get("/mtls/messages")]
    #[pre_authorize("hasAnyRole('acme-user', 'acme-admin')")]
    async fn mtls_messages(
        svc: Inject<DownstreamService>,
    ) -> Result<Json<serde_json::Value>, AppError> {
        tracing::info!(
            handler = "DownstreamController::mtls_messages",
            "handling request"
        );
        let body = svc
            .call_mtls()
            .await
            .map_err(|e| failed("DownstreamController::mtls_messages", e))?;
        Ok(Json(body))
    }
}

pub struct MeController;

#[controller("/api/me")]
impl MeController {
    /// The validated identity, as the React UI expects it. The token's
    /// signature/issuer/expiry were already checked by the middleware; this
    /// handler only renders claims (plus the principal's normalized roles).
    #[get("")]
    #[pre_authorize("isAuthenticated()")]
    async fn me(
        principal: Principal,
        user: CurrentUser,
    ) -> Result<Json<serde_json::Value>, AppError> {
        tracing::info!(handler = "MeController::me", "handling request");
        let claims = decode_claims(user.bearer().token()).map_err(|e| {
            failed(
                "MeController::me",
                AppError::Internal(anyhow::anyhow!(
                    "validated token payload could not be decoded: {e}"
                )),
            )
        })?;

        let mut roles: Vec<String> = principal
            .roles()
            .iter()
            .map(|role| role.as_str().to_owned())
            .collect();
        roles.sort();

        let scopes = claims
            .get("scope")
            .and_then(serde_json::Value::as_str)
            .map(|scope| {
                scope
                    .split_whitespace()
                    .map(str::to_owned)
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();

        let expires_at = claims
            .get("exp")
            .and_then(serde_json::Value::as_i64)
            .and_then(|seconds| DateTime::from_timestamp(seconds, 0))
            .map(|instant| instant.to_rfc3339_opts(SecondsFormat::Millis, true));

        Ok(Json(serde_json::json!({
            "subject": principal.subject(),
            "username": claims.get("preferred_username").and_then(serde_json::Value::as_str),
            "email": claims.get("email").and_then(serde_json::Value::as_str),
            "issuer": claims.get("iss").and_then(serde_json::Value::as_str),
            "expiresAt": expires_at,
            "roles": roles,
            "scopes": scopes,
            "serverTime": Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true),
        })))
    }
}

/// CGU anchor: see [`crate::pin_registrations`]. Naming the controller types
/// forces the object files holding their `linkme` descriptors to be linked.
pub(crate) fn pin() {
    use std::any::TypeId;
    std::hint::black_box((
        TypeId::of::<ItemController>(),
        TypeId::of::<DownstreamController>(),
        TypeId::of::<MeController>(),
    ));
}
