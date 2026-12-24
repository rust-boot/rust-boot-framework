//! Increment 5 + 6a + 7 + 8 + 9 + 10 + 11 web sample — a small axum app wired by
//! rust-boot, with a real SeaORM/sqlite data layer, policy-driven outbound
//! HTTP, an installed observability pipeline, and bearer auth extractors.
//!
//! Demonstrates: `#[config]` binding, a `#[component]` service, `#[controller]`
//! routes with the concrete `Inject<Concrete>` DI extractor **and** the
//! ADR-0019 trait-object seam (`Inject<dyn Trait + Send + Sync>` supplied via
//! `ContextBuilder::register_dyn`), a `Validated<Json<T>>` POST (typed 400 on
//! bad input), and the RFC 7807 `problem+json` 404 fallback. Increment 6a
//! adds: `ContextBuilder::register` for the runtime-built connection pool,
//! the `TxState` guard (`SeaTx`) committing two statements atomically and
//! rolling back via `Drop` on a rejected POST, `SeaCrudRepo` behind
//! `Inject<dyn CrudRepo<…>>`, and startup migrations through
//! `MigrationLifecycle` gated on `data.migrate_on_start` (LLD-04 §4).
//! Increment 7 adds: `BootHttpClient` calling an in-process "backend"
//! service — `GET /propagate` shows the inbound correlation id flowing out
//! automatically through the task-local (no plumbing), with `authorization`
//! obeying the host allow-list (forwarded here because `127.0.0.1` is
//! listed; strip it from the policy to watch it vanish). Increment 8 adds:
//! the observability pipeline — `observability::init` installs subscriber +
//! OTel provider + metrics recorder, every request runs inside an
//! `http_request` span (correlation/trace ids in logs and in
//! `RequestContext`), and `/propagate` continues the caller's W3C trace
//! into the outbound `traceparent`. Increment 10 mounts the actuator
//! (`/actuator/{health,info,metrics,env,components}` — note: **components**,
//! the registry's own word, not `beans`), including a real DB readiness
//! probe and config redaction visible at `/actuator/env`. Increment 11 makes
//! the outbound client auto-configured (nothing in this crate builds it).
//!
//! ## Why this is a library (increment 13)
//!
//! The demo used to be a single `main.rs`, which made it **untestable**: an
//! integration test cannot import anything from a binary crate, so every claim
//! above was verified by hand with `curl`. Splitting the app into this library
//! plus a thin `main.rs` lets `tests/app.rs` drive the *real* router through
//! `rust-boot-test` (same handlers, same layers, same actuator mount, no socket),
//! which is what turned the curl list below into regressions.
//!
//! Uses `rust_boot_framework::run_with` rather than `#[rust_boot_framework::main]` because the
//! default `#[main]` bootstrap constructs the context with a stock builder
//! and cannot pass `register`/`register_dyn` (still open, progress-plan §5
//! increment 13).
//!
//! ```sh
//! cargo run -p web-demo
//! # then:
//! curl 'localhost:3000/hello/world'                    # concrete Inject<Greeter>
//! curl localhost:3000/orders                           # Inject<dyn CrudRepo> (empty at first)
//! curl -X POST localhost:3000/orders -H 'content-type: application/json' \
//!      -d '{"customer":"ada","qty":2}'                 # 201 — guard commit (order + audit rows)
//! curl localhost:3000/orders                           # the order is listed
//! curl -X POST localhost:3000/orders -H 'content-type: application/json' \
//!      -d '{"customer":"max","qty":500}'               # 409 — guard dropped → BOTH inserts rolled back
//! curl -X POST localhost:3000/orders -H 'content-type: application/json' \
//!      -d '{"customer":"","qty":2}'                    # 400 — validation fails, tx never begins
//! curl localhost:3000/missing                          # 404 application/problem+json
//! curl -i localhost:3000/admin/public                  # 200 (no auth needed)
//! curl -i localhost:3000/admin/any                     # 401 (no credential)
//! curl -i -H 'authorization: Bearer t0k3n' localhost:3000/admin/any    # 200 (presence)
//! curl -i -H 'authorization: Basic abc' localhost:3000/admin/secret    # 401 (wrong scheme)
//! curl -i localhost:3000/actuator/health               # 200 UP (alive+db)
//! curl localhost:3000/actuator/env                     # secrets + URL userinfo redacted
//! curl -i localhost:3000/propagate                     # backend sees THIS request's x-correlation-id
//! # change config without touching code — three layers, highest wins:
//! #   1. edit application.yml (in this crate's directory) and restart
//! #   2. env:  RUST_BOOT_APP__GREETING="Howdy" cargo run -p web-demo
//! #   3. CLI:  cargo run -p web-demo -- --app.greeting=Howdy
//! # (nested keys use `__` in env and `.` in CLI: RUST_BOOT_DATA__MIGRATE_ON_START=false)
//! ```

pub mod app;
pub mod backend;
pub mod bootstrap;
pub mod controllers;
pub mod health;
pub mod model;

pub use app::{AppConfig, Clock, Greeter, Message, UtcClock};
pub use controllers::BackendUrl;
pub use model::{audit, orders};

use std::sync::Arc;

use rust_boot_core::{AppContext, Config, ContextBuilder};
use rust_boot_data::{CrudRepo, Migrator as DataMigrator};
use rust_boot_data_seaorm::{SeaCrudRepo, SeaMigrator, SeaOrm};
use sea_orm::DbErr;

/// Force the linker to load every CGU in this crate that contributes a `linkme`
/// slice entry, plus the autoconfigure module's CGU.
///
/// **Why a demo needs this at all** (LLD-02 §2.4): section-based slice
/// collection only sees statics in object files the linker actually *loaded*.
/// While every `#[component]`/`#[controller]`/`HEALTH_INDICATORS` lived in
/// `main.rs`, they were binary-crate objects — always linked. Moving them into a
/// library made them archive members, which the linker may skip when nothing
/// references them, and the failure mode is *silent*: the app builds, boots, and
/// serves 404s because no controller registered.
///
/// So both entry points call this exactly once: `main.rs` before bootstrapping,
/// and every integration test before building a context. `tests/app.rs` asserts
/// `/actuator/components` and the health document are populated, so if the
/// anchoring ever regresses, a test fails instead of a demo silently halving.
pub fn pin_registrations() {
    controllers::pin();
    health::pin();
    bootstrap::pin();
    app::pin();
    // The autoconfigure module lives in another crate's archive: referencing its
    // anchor is what pulls `HTTP_CLIENT_MODULE` (and its `HttpConfig`
    // descriptor) into this binary.
    rust_boot_autoconfigure::http_client_anchor();
}

/// The demo's config: **`application.yml`** (next to this file) plus the fake
/// secrets that exist only to demonstrate `/actuator/env` redaction.
///
/// Precedence, lowest to highest: `application.yml` → the layers below →
/// process env → CLI args. So a developer can change anything here with an env
/// var or an argument, and change the rest by editing the file and restarting —
/// no recompile.
#[must_use]
pub fn config() -> Config {
    config_overlaying("")
}

/// [`config`] with an extra TOML layer applied **last**, so it wins over the
/// file. This is how a test flips one value without restating the whole set —
/// and a live demonstration of the precedence model (LLD-02 §3).
#[must_use]
pub fn config_overlaying(toml: &str) -> Config {
    // Deliberately *not* in application.yml: pretend secrets, committed on
    // purpose so `/actuator/env` can show key-pattern and URL-userinfo masking.
    // Real credentials belong in the environment, not in a tracked file.
    // `credentials` rather than `secrets`: `secrets.*` is now the rust-boot-secrets
    // starter's strict config schema (ADR-0030), and the bait only needs a
    // secret-shaped key for /actuator/env redaction.
    let bait = "[credentials]\napi-token = \"demo-token-123\"\n\
                [datasource]\nurl = \"postgres://admin:demo-pw@db.internal/app\"\npassword = \"demo-pw\"";
    let mut builder = Config::builder()
        // Pinned so `cargo run -p web-demo` finds the file from any working
        // directory. A real app leaves `dir` at its default (process cwd).
        .dir(std::path::Path::new(env!("CARGO_MANIFEST_DIR")))
        .toml_str(bait);
    if !toml.is_empty() {
        builder = builder.toml_str(toml);
    }
    builder.build().expect("web-demo config builds")
}

/// Build the *graph inputs*: connect the pool, spawn the in-process backend, and
/// register the runtime-built leaves — everything `#[rust_boot_framework::main]` cannot
/// express today.
///
/// The outbound `BootHttpClient` is deliberately **not** registered: increment
/// 11's autoconfigure module supplies it (backing off if this crate ever does),
/// with its policy/allow-list from `context.propagation.*` above.
///
/// # Panics
/// On sqlite pool creation failure — a demo does not need a typed error path.
pub async fn builder() -> ContextBuilder {
    builder_with(config()).await
}

/// [`builder`] with an explicit config (see [`config_overlaying`]).
pub async fn builder_with(config: Config) -> ContextBuilder {
    pin_registrations();

    // The pool is a runtime object: connect first, then hand the *instance* to
    // the graph (concrete leaf: controllers see `Inject<DatabaseConnection>`,
    // repos and migrators share one Arc).
    let db = Arc::new(
        SeaOrm::connect("sqlite::memory:")
            .await
            .expect("sqlite pool"),
    );

    let migrator: Arc<dyn DataMigrator + Send + Sync> = Arc::new(SeaMigrator::<
        model::migration::Migrator,
    >::new(Arc::clone(&db)));
    let repo: Arc<dyn CrudRepo<orders::Model, Id = i32, Error = DbErr> + Send + Sync> =
        Arc::new(SeaCrudRepo::<orders::Entity>::new(Arc::clone(&db)));
    let backend = BackendUrl(backend::spawn().await);

    AppContext::builder()
        .config(config)
        .register(db)
        .register(Arc::new(backend))
        // /actuator/info payload — the app owns its metadata.
        .register(Arc::new(rust_boot_actuator::AppInfo(serde_json::json!({
            "app": { "name": "web-demo", "version": env!("CARGO_PKG_VERSION") }
        }))))
        .register_dyn::<dyn Clock + Send + Sync>(Arc::new(UtcClock))
        .register_dyn::<dyn DataMigrator + Send + Sync>(migrator)
        .register_dyn(repo)
}

/// The router the demo serves: every controller **plus** the actuator nested
/// explicitly (mounting that router *is* the opt-in — increment 10's decision).
///
/// # Errors
/// Propagates [`rust_boot_web::WebError`] from controller validation
/// (a missing `Inject<T>` edge).
pub fn app_router(ctx: Arc<AppContext>) -> Result<axum::Router<()>, rust_boot_web::WebError> {
    Ok(rust_boot_web::build_root_router(Arc::clone(&ctx))?
        .nest("/actuator", rust_boot_actuator::router(ctx)))
}

/// Test/demo convenience: build, validate, and start the graph (which runs the
/// `data.migrate_on_start` migrations through `DbBootstrap`).
///
/// # Panics
/// On graph validation or migration failure — with the framework's named error,
/// which is what a caller wants to see.
pub async fn started_context() -> Arc<AppContext> {
    started_context_with(config()).await
}

/// [`started_context`] with an explicit config.
pub async fn started_context_with(config: Config) -> Arc<AppContext> {
    let ctx = Arc::new(
        builder_with(config)
            .await
            .build()
            .expect("web-demo graph builds"),
    );
    ctx.start().await.expect("migrations run");
    ctx
}
