//! ACME sample on rust-boot.
//!
//! The Spring Boot reference lives beside this workspace in
//! `sample-spring-boot`; this crate reproduces its behaviour with rust-boot:
//!
//! * Keycloak OIDC (authorization-code + PKCE) in the React SPA,
//! * JWT resource-server validation against the Keycloak JWKS endpoint,
//! * controller **and** service role checks (route-level and method-level
//!   `#[pre_authorize]`),
//! * CRUD on a file-backed SQLite database through SeaORM,
//! * JWT relay to a plain-HTTP downstream mock and to an mTLS downstream
//!   mock, with startup migrations and seeded rows,
//! * actuator health/info endpoints, CORS for the Vite dev server, and the
//!   same Docker Compose topology.
//!
//! The crate is split into a library + thin `main.rs` so the real router can
//! be driven by `rust-boot-test` (same handlers, layers, and actuator mount).

pub mod auth;
pub mod bootstrap;
pub mod config;
pub mod controllers;
pub mod downstream;
pub mod dto;
pub mod health;
pub mod model;
pub mod service;

use std::sync::Arc;
use std::time::Duration;

use axum::http::{header, HeaderValue, Method};
use axum::Router;
use chrono::{SecondsFormat, Utc};
use rust_boot_core::{AppContext, Config, ContextBuilder};
use rust_boot_data::Migrator as DataMigrator;
use rust_boot_data_seaorm::{SeaMigrator, SeaOrm};
use sea_orm::ActiveValue::{NotSet, Set};
use sea_orm::{DatabaseConnection, EntityTrait};
use tower_http::cors::CorsLayer;

use crate::auth::KeycloakAuthenticator;
use crate::config::{config_dir, AppConfig};
use crate::downstream::Downstreams;
use crate::model::items;

/// Force the linker to load every object file that contributes a `linkme`
/// slice entry (LLD-02 §2.4). Without this an unreferenced archive member can
/// be dropped and the app would boot with no controllers, health probes, or
/// config descriptor.
pub fn pin_registrations() {
    config::pin();
    controllers::pin();
    health::pin();
    bootstrap::pin();
    service::pin();
}

/// The sample's merged configuration: `application.yml` beside this crate,
/// overridable by `RUST_BOOT_*` env vars and CLI args.
#[must_use]
pub fn config() -> Config {
    config_overlaying("")
}

/// [`config()`] with an extra TOML layer applied last (tests flip one value).
#[must_use]
pub fn config_overlaying(toml: &str) -> Config {
    let mut builder = Config::builder().dir(config_dir());
    if !toml.is_empty() {
        builder = builder.toml_str(toml);
    }
    builder.build().expect("sample-rust-boot config builds")
}

/// Build the graph inputs: connect SQLite, build the JWT verifier and the
/// downstream clients, and register the runtime-built leaves.
///
/// # Panics
/// On SQLite connection failure, invalid downstream certificates, or an
/// invalid `app.security.*` block — all startup failures in this sample.
pub async fn builder() -> ContextBuilder {
    builder_with(config()).await
}

/// [`builder`] with explicit config.
pub async fn builder_with(config: Config) -> ContextBuilder {
    let app_config: AppConfig = config.extract_prefix("app").expect("app.* config binds");
    let authenticator = Arc::new(
        KeycloakAuthenticator::new(&app_config.security).expect("JWT verifier initializes"),
    );
    builder_with_auth(config, authenticator).await
}

/// [`builder_with`] with an injected authenticator (tests use an HMAC secret
/// instead of a live Keycloak JWKS endpoint).
pub async fn builder_with_auth(
    config: Config,
    authenticator: Arc<KeycloakAuthenticator>,
) -> ContextBuilder {
    pin_registrations();

    let app_config: AppConfig = config.extract_prefix("app").expect("app.* config binds");

    let db = Arc::new(
        SeaOrm::connect(&database_url(&app_config.database.url))
            .await
            .expect("sqlite pool"),
    );
    let migrator: Arc<dyn DataMigrator + Send + Sync> = Arc::new(SeaMigrator::<
        model::migration::Migrator,
    >::new(Arc::clone(&db)));
    // The same `context.propagation.*` policy the web ContextLayer binds:
    // outbound downstream calls propagate correlation/trace/whitelisted
    // attributes, and the bearer only where authorization allows the host.
    let context_config: rust_boot_core::ContextConfig = config
        .extract_prefix("context")
        .expect("context.* config binds");
    let downstreams = Arc::new(
        Downstreams::new(&app_config.downstream, context_config.propagation)
            .expect("downstream clients initialize"),
    );

    AppContext::builder()
        .config(config)
        .register(db)
        .register(downstreams)
        .register(authenticator)
        .register(Arc::new(rust_boot_actuator::AppInfo(serde_json::json!({
            "app": {
                "name": "sample-rust-boot",
                "version": env!("CARGO_PKG_VERSION"),
                "description": "ACME sample: Keycloak OIDC, JWT relay, mTLS, SQLite CRUD"
            }
        }))))
        .register_dyn::<dyn DataMigrator + Send + Sync>(migrator)
}

/// Anchor a relative SQLite file URL at the config directory, so
/// `cargo run -p sample-rust-boot` from the workspace root still writes the
/// database beside the sample rather than into the caller's cwd.
fn database_url(raw: &str) -> String {
    let Some(rest) = raw.strip_prefix("sqlite://") else {
        return raw.to_owned();
    };
    let (file, query) = rest.split_once('?').unwrap_or((rest, ""));
    if file.is_empty() || file == ":memory:" || file.starts_with('/') {
        return raw.to_owned();
    }
    let absolute = config_dir().join(file);
    if query.is_empty() {
        format!("sqlite://{}", absolute.display())
    } else {
        format!("sqlite://{}?{query}", absolute.display())
    }
}

/// The router the sample serves: API controllers behind authentication, the
/// actuator mounted separately (`health`/`info` public, the rest authenticated),
/// and CORS for the browser.
///
/// # Errors
/// Propagates [`rust_boot_web::WebError`] from controller validation.
pub fn app_router(ctx: Arc<AppContext>) -> Result<Router<()>, rust_boot_web::WebError> {
    let authenticator = ctx
        .get::<KeycloakAuthenticator>()
        .expect("KeycloakAuthenticator is registered");
    let authenticator: Arc<dyn rust_boot_security::Authenticator> = authenticator;
    let auth_layer = axum::middleware::from_fn_with_state(
        Arc::clone(&authenticator),
        rust_boot_security::middleware::require_authenticated,
    );

    // `route_layer` authenticates matched API routes only; the 404 fallback
    // stays a 404 instead of becoming a 401.
    let api = rust_boot_web::build_root_router(Arc::clone(&ctx))?.route_layer(auth_layer);
    let actuator = rust_boot_actuator::router(Arc::clone(&ctx)).layer(
        axum::middleware::from_fn_with_state(authenticator, protect_actuator),
    );
    let app = Router::new().merge(api).nest("/actuator", actuator);

    let app_config = ctx.get::<AppConfig>().expect("AppConfig is bound");
    Ok(app.layer(cors_layer(&app_config)))
}

/// Spring exposes only `health` and `info` unauthenticated
/// (`management.endpoints.web.exposure` + the filter chain). The actuator router
/// carries every endpoint, so this middleware keeps the two probe endpoints
/// public and requires a valid bearer token for the rest.
async fn protect_actuator(
    axum::extract::State(authenticator): axum::extract::State<
        Arc<dyn rust_boot_security::Authenticator>,
    >,
    mut req: axum::extract::Request,
    next: axum::middleware::Next,
) -> Result<axum::response::Response, rust_boot_web::AppError> {
    let path = req.uri().path();
    // A nested router may see the prefix stripped; accept both forms.
    let path = path.strip_prefix("/actuator").unwrap_or(path);
    let public = path == "/health" || path.starts_with("/health/") || path == "/info";
    if !public {
        let principal = authenticator.authenticate(req.headers()).await?;
        req.extensions_mut().insert(principal.clone());
        // Mirror `require_authenticated`: scope the principal for method
        // guards in actuator-backed services as well.
        return Ok(rust_boot_security::with_principal(principal, next.run(req)).await);
    }
    Ok(next.run(req).await)
}

fn cors_layer(config: &AppConfig) -> CorsLayer {
    let origins: Vec<HeaderValue> = config
        .cors_allowed_origins
        .split(',')
        .map(str::trim)
        .filter(|origin| !origin.is_empty())
        .filter_map(|origin| origin.parse().ok())
        .collect();

    CorsLayer::new()
        .allow_origin(origins)
        .allow_methods([
            Method::GET,
            Method::POST,
            Method::PUT,
            Method::PATCH,
            Method::DELETE,
            Method::OPTIONS,
        ])
        .allow_headers([
            header::AUTHORIZATION,
            header::CONTENT_TYPE,
            header::ACCEPT,
            header::ORIGIN,
            header::USER_AGENT,
        ])
        .expose_headers([header::WWW_AUTHENTICATE])
        .allow_credentials(true)
        .max_age(Duration::from_secs(3600))
}

/// Seed the three demo rows on an empty database (Spring's `DataSeeder`).
///
/// # Errors
/// SQLite failures (reads or inserts).
pub async fn seed(ctx: &AppContext) -> anyhow::Result<()> {
    let db = ctx
        .get::<DatabaseConnection>()
        .expect("DatabaseConnection is registered");
    let existing = items::Entity::find().all(db.as_ref()).await?;
    if !existing.is_empty() {
        return Ok(());
    }

    let now = Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true);
    for (name, description, quantity) in [
        ("ACME Core", "Reinsurance core platform", 12),
        ("ACME Gateway", "API gateway for downstream integrations", 4),
        ("ACME Reporting", "Monthly underwriting reports", 7),
    ] {
        items::Entity::insert(items::ActiveModel {
            id: NotSet,
            name: Set(name.to_owned()),
            description: Set(Some(description.to_owned())),
            quantity: Set(quantity),
            created_at: Set(now.clone()),
        })
        .exec(db.as_ref())
        .await?;
    }
    Ok(())
}

/// Test/demo convenience: build, validate, and start the graph (running the
/// `data.migrate_on_start` migration).
///
/// # Panics
/// On graph validation or migration failure.
pub async fn started_context() -> Arc<AppContext> {
    started_context_with(config(), None).await
}

/// [`started_context`] with explicit config and an optional test authenticator.
pub async fn started_context_with(
    config: Config,
    authenticator: Option<Arc<KeycloakAuthenticator>>,
) -> Arc<AppContext> {
    let builder = match authenticator {
        Some(auth) => builder_with_auth(config, auth).await,
        None => builder_with(config).await,
    };
    let ctx = Arc::new(builder.build().expect("sample-rust-boot graph builds"));
    ctx.start().await.expect("startup migrations run");
    ctx
}
