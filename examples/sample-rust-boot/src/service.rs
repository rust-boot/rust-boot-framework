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
use rust_boot_cache::CacheManager;
use rust_boot_framework::{cache_evict, cache_put, cacheable, component, pre_authorize};
use rust_boot_web::AppError;
use sea_orm::ActiveValue::{NotSet, Set, Unchanged};
use sea_orm::{DatabaseConnection, DbErr, EntityTrait};

use crate::analytics::AnalyticsPublisher;
use crate::dto::ItemRequest;
use crate::model::items;

fn db_error(context: &'static str, error: DbErr) -> AppError {
    tracing::error!(operation = context, error = %error, "database operation failed");
    AppError::Internal(anyhow::Error::new(error).context(context))
}

pub struct ItemService {
    db: Arc<DatabaseConnection>,
    caches: Arc<dyn CacheManager + Send + Sync>,
}

#[component]
impl ItemService {
    #[allow(clippy::new_without_default)]
    pub fn new(db: Arc<DatabaseConnection>, caches: Arc<dyn CacheManager + Send + Sync>) -> Self {
        Self { db, caches }
    }

    #[cacheable(cache = "items", key = "all", manager = self.caches)]
    #[pre_authorize("hasAnyRole('acme-user', 'acme-admin')")]
    pub async fn find_all(&self) -> Result<Vec<items::Model>, AppError> {
        items::Entity::find()
            .all(self.db.as_ref())
            .await
            .map_err(|e| db_error("items.list", e))
    }

    #[cacheable(cache = "items", key = id, manager = self.caches)]
    #[pre_authorize("hasAnyRole('acme-user', 'acme-admin')")]
    pub async fn find_by_id(&self, id: i64) -> Result<items::Model, AppError> {
        self.load(id).await
    }

    #[cache_evict(cache = "items", all_entries = true, manager = self.caches)]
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

    // The list entry ("all") is invalidated first; the put then refreshes the
    // by-id entry. Stacking order is the contract (ADR-0029 §4): post-body
    // steps run inner-first, so the put must be listed second.
    #[cache_evict(cache = "items", key = "all", manager = self.caches)]
    #[cache_put(cache = "items", key = id, manager = self.caches)]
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

    #[cache_evict(cache = "items", all_entries = true, manager = self.caches)]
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
    clients: Arc<rust_boot_http_client::HttpClients>,
    analytics: Arc<AnalyticsPublisher>,
}

#[component]
impl DownstreamService {
    #[allow(clippy::new_without_default)]
    pub fn new(
        clients: Arc<rust_boot_http_client::HttpClients>,
        analytics: Arc<AnalyticsPublisher>,
    ) -> Self {
        Self { clients, analytics }
    }

    #[pre_authorize("hasAnyRole('acme-user', 'acme-admin')")]
    pub async fn call_jwt(&self) -> Result<serde_json::Value, AppError> {
        let client = self.client("downstream-jwt")?;
        let url = client.url("/api/messages");
        let response = call_messages(client, "downstream-jwt").await;
        self.publish_downstream_event("downstream-jwt", &url).await;
        response
    }

    #[pre_authorize("hasAnyRole('acme-user', 'acme-admin')")]
    pub async fn call_mtls(&self) -> Result<serde_json::Value, AppError> {
        let client = self.client("downstream-mtls")?;
        let url = client.url("/api/messages");
        let response = call_messages(client, "downstream-mtls").await;
        self.publish_downstream_event("downstream-mtls", &url).await;
        response
    }

    /// Publish one `{ user_id, downstream_url }` event per Downstream A/B click.
    ///
    /// Best-effort: a Kafka outage is logged and never turns a successful
    /// downstream response into an error.
    async fn publish_downstream_event(&self, label: &str, url: &str) {
        let user_id = rust_boot_security::current_principal()
            .map(|principal| principal.subject().to_owned())
            .unwrap_or_else(|| "anonymous".to_owned());
        match self.analytics.publish(&user_id, url).await {
            Ok(()) => tracing::info!(
                downstream = label,
                user_id = %user_id,
                downstream_url = url,
                topic = self.analytics.topic(),
                "downstream analytics event published"
            ),
            Err(error) => tracing::error!(
                downstream = label,
                user_id = %user_id,
                downstream_url = url,
                error = %error,
                "failed to publish downstream analytics event"
            ),
        }
    }

    /// A configured downstream client; the registry is populated from
    /// `http-client.clients.<name>` (base URL, transport, TLS paths).
    fn client(&self, name: &str) -> Result<rust_boot_http_client::HttpClient, AppError> {
        self.clients.get(name).ok_or_else(|| {
            tracing::error!(client = name, "named HTTP client is not configured");
            AppError::Internal(anyhow::anyhow!(
                "http-client client `{name}` is not configured"
            ))
        })
    }
}

/// GET `/api/messages` through a framework client: propagation (correlation,
/// traceparent, whitelisted attributes, gated bearer) is applied by
/// `Outbound::send` from the ambient request context.
async fn call_messages(
    client: rust_boot_http_client::HttpClient,
    label: &str,
) -> Result<serde_json::Value, AppError> {
    tracing::info!(downstream = label, url = %client.url("/api/messages"), "calling downstream");
    let response = client.get("/api/messages").send().await.map_err(|e| {
        tracing::error!(downstream = label, error = %e, "downstream call failed");
        AppError::Upstream {
            reason: format!("{label} call failed: {e}"),
        }
    })?;
    if !response.status().is_success() {
        let status = response.status();
        tracing::error!(
            downstream = label,
            status = status.as_u16(),
            "downstream returned non-2xx"
        );
        return Err(AppError::Upstream {
            reason: format!("{label} call failed: HTTP {status}"),
        });
    }
    response.json::<serde_json::Value>().await.map_err(|e| {
        tracing::error!(downstream = label, error = %e, "downstream returned invalid JSON");
        AppError::Upstream {
            reason: format!("{label} call failed: invalid JSON: {e}"),
        }
    })
}

/// CGU anchor — see [`crate::pin_registrations`].
pub(crate) fn pin() {
    use std::any::TypeId;
    std::hint::black_box((
        TypeId::of::<ItemService>(),
        TypeId::of::<DownstreamService>(),
    ));
}
