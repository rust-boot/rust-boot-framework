//! Business services with their own authorization checks.
//!
//! Method-level `#[pre_authorize]` is Spring's service-level `@PreAuthorize`:
//! it reads the request-local [`Principal`](rust_boot_security::Principal)
//! scoped by `require_authenticated`, so a service signature carries only
//! business arguments. The guard is a body rewrite, not a pointcut, but it runs
//! on every call to the annotated method — including internal callers that skip
//! the web layer.

use std::sync::Arc;

use chrono::{SecondsFormat, Utc};
use rust_boot_framework::{component, pre_authorize};
use rust_boot_web::AppError;
use sea_orm::ActiveValue::{NotSet, Set, Unchanged};
use sea_orm::{DatabaseConnection, DbErr, EntityTrait};

use crate::downstream::Downstreams;
use crate::dto::ItemRequest;
use crate::model::items;

fn db_error(context: &'static str, error: DbErr) -> AppError {
    tracing::error!(operation = context, error = %error, "database operation failed");
    AppError::Internal(anyhow::Error::new(error).context(context))
}

pub struct ItemService {
    db: Arc<DatabaseConnection>,
}

#[component]
impl ItemService {
    #[allow(clippy::new_without_default)]
    pub fn new(db: Arc<DatabaseConnection>) -> Self {
        Self { db }
    }

    #[pre_authorize("hasAnyRole('acme-user', 'acme-admin')")]
    pub async fn find_all(&self) -> Result<Vec<items::Model>, AppError> {
        items::Entity::find()
            .all(self.db.as_ref())
            .await
            .map_err(|e| db_error("items.list", e))
    }

    #[pre_authorize("hasAnyRole('acme-user', 'acme-admin')")]
    pub async fn find_by_id(&self, id: i64) -> Result<items::Model, AppError> {
        self.load(id).await
    }

    #[pre_authorize("hasAnyRole('acme-user', 'acme-admin')")]
    pub async fn create(&self, request: ItemRequest) -> Result<items::Model, AppError> {
        let inserted = items::Entity::insert(items::ActiveModel {
            id: NotSet,
            name: Set(request.name),
            description: Set(request.description),
            quantity: Set(request.quantity),
            created_at: Set(Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)),
        })
        .exec(self.db.as_ref())
        .await
        .map_err(|e| db_error("items.insert", e))?;
        tracing::info!(
            operation = "items.create",
            id = inserted.last_insert_id,
            "item created"
        );
        self.load(inserted.last_insert_id).await
    }

    #[pre_authorize("hasAnyRole('acme-user', 'acme-admin')")]
    pub async fn update(&self, id: i64, request: ItemRequest) -> Result<items::Model, AppError> {
        let existing = self.load(id).await?;

        let updated = items::Entity::update(items::ActiveModel {
            id: Set(existing.id),
            name: Set(request.name),
            description: Set(request.description),
            quantity: Set(request.quantity),
            created_at: Unchanged(existing.created_at),
        })
        .exec(self.db.as_ref())
        .await
        .map_err(|e| db_error("items.update", e))?;
        tracing::info!(operation = "items.update", id, "item updated");
        Ok(updated)
    }

    #[pre_authorize("hasRole('acme-admin')")]
    pub async fn delete(&self, id: i64) -> Result<(), AppError> {
        self.load(id).await?;
        items::Entity::delete_by_id(id)
            .exec(self.db.as_ref())
            .await
            .map_err(|e| db_error("items.delete", e))?;
        tracing::info!(operation = "items.delete", id, "item deleted");
        Ok(())
    }

    async fn load(&self, id: i64) -> Result<items::Model, AppError> {
        items::Entity::find_by_id(id)
            .one(self.db.as_ref())
            .await
            .map_err(|e| db_error("items.find", e))?
            .ok_or_else(|| AppError::NotFound {
                resource: "item".into(),
                detail: Some(format!("Item {id} not found")),
            })
    }
}

pub struct DownstreamService {
    downstreams: Arc<Downstreams>,
}

#[component]
impl DownstreamService {
    #[allow(clippy::new_without_default)]
    pub fn new(downstreams: Arc<Downstreams>) -> Self {
        Self { downstreams }
    }

    #[pre_authorize("hasAnyRole('acme-user', 'acme-admin')")]
    pub async fn call_jwt(&self) -> Result<serde_json::Value, AppError> {
        self.downstreams.jwt_messages().await
    }

    #[pre_authorize("hasAnyRole('acme-user', 'acme-admin')")]
    pub async fn call_mtls(&self) -> Result<serde_json::Value, AppError> {
        self.downstreams.mtls_messages().await
    }
}

/// CGU anchor — see [`crate::pin_registrations`].
pub(crate) fn pin() {
    use std::any::TypeId;
    std::hint::black_box((
        TypeId::of::<ItemService>(),
        TypeId::of::<DownstreamService>(),
    ));
}
