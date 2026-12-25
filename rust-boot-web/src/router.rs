//! Controller registry, deterministic router assembly, and startup DI
//! validation (LLD-03 §1–§2; ADR-0011 addendum; ADR-0019).
//!
//! The `#[controller]` macro (step 6) emits one `ControllerDescriptor` per
//! controller into the `CONTROLLERS` `linkme` slice (owned by this crate, not
//! core). `rust-boot-web` folds them into a single axum `Router` and validates
//! that every `Inject<T>` edge resolves to a registered component before
//! serving (ADR-0011 §Decision.3).

use std::sync::Arc;

use axum::Router;
use linkme::distributed_slice;
use rust_boot_core::context::DefaultPropagator;
use rust_boot_core::AppContext;

use crate::context_layer::ContextLayer;
use crate::error::{not_found_fallback, WebError};
use crate::state::AppState;
use crate::timeout::{RequestTimeoutLayer, ServerConfig};

/// Constructs a controller's sub-`Router`, hydrating its `Inject<T>` components
/// from `ctx` into per-route `Extension` layers (ADR-0011 §Decision.1). Emitted
/// by `#[controller]`.
pub type RouterBuildFn = fn(&AppContext) -> Router<AppState>;

/// A compile-time presence probe for one injected component (TypeId-only DI,
/// ADR-0008). Const-constructible fn-ptrs only — the same shape as core's
/// `ComponentDescriptor`/`Dependency` (ADR-0007).
#[derive(Clone, Copy)]
pub struct Injection {
    /// Diagnostic name for errors only — `std::any::type_name::<T>()` or the
    /// written trait-object path (`"dyn Repo + Send + Sync"`).
    pub display: fn() -> &'static str,
    /// The injected type's `TypeId` (concrete **or** trait object). Seeds
    /// `rust-boot-test`'s slice reachability: pruning a graph means naming what
    /// controllers require, which `display`/`present` alone cannot express
    /// (increment-12 plan D4).
    pub type_id: fn() -> std::any::TypeId,
    /// Resolves to `true` iff the component is registered: `ctx.get::<T>()` for
    /// a concrete type, `ctx.get_dyn::<dyn Trait + Send + Sync>()` for a trait
    /// object (ADR-0019). This is the TypeId-based check that replaces the old
    /// string-name match, which was fragile across `use` aliases.
    pub present: fn(&AppContext) -> bool,
}

/// Metadata for one `#[controller]` (LLD-03 §1.1).
pub struct ControllerDescriptor {
    /// Controller type name, used for deterministic merge ordering and errors.
    pub name: &'static str,
    /// The components injected by this controller's handlers.
    pub injected: &'static [Injection],
    /// Builds this controller's router (called once at assembly).
    pub build_router: RouterBuildFn,
}

impl ControllerDescriptor {
    /// Const constructor used by the macro (ADR-0007 const-constructibility).
    pub const fn new(
        name: &'static str,
        injected: &'static [Injection],
        build_router: RouterBuildFn,
    ) -> Self {
        Self {
            name,
            injected,
            build_router,
        }
    }
}

/// All registered controllers (ADR-0007 distributed slice). Assembled by the
/// linker from `#[controller]` registrations; order is unspecified — always go
/// through [`sorted_controllers`] for a deterministic view.
#[allow(unsafe_code)]
#[distributed_slice]
pub static CONTROLLERS: [ControllerDescriptor];

/// Every controller, name-sorted for deterministic merge order (LLD-03 §1).
pub fn sorted_controllers() -> Vec<&'static ControllerDescriptor> {
    let mut v: Vec<&'static ControllerDescriptor> = CONTROLLERS.iter().collect();
    v.sort_by_key(|c| c.name);
    v
}

/// Fold every controller's router into one root `Router<AppState>`, plus any
/// hand-written `extra` router escape hatch (HLD-03 §1.3). Merge order is
/// deterministic (name-sorted).
pub fn assemble_router(ctx: &AppContext, extra: Option<Router<AppState>>) -> Router<AppState> {
    assemble_router_selecting(ctx, extra, None)
}

/// Assemble from a controller subset (see [`selected_controllers`]).
pub fn assemble_router_selecting(
    ctx: &AppContext,
    extra: Option<Router<AppState>>,
    include: Option<&[&str]>,
) -> Router<AppState> {
    let mut root = extra.unwrap_or_default();
    for c in selected_controllers(include) {
        root = root.merge((c.build_router)(ctx));
    }
    root
}

/// Validate that every `Inject<T>` edge names a registered component, before
/// serving — ADR-0011 §Decision.3. Iterates the whole `linkme` `CONTROLLERS`
/// slice (all crates), so cross-crate gaps fail fast at startup rather than as
/// a request-time 500.
pub fn validate_controllers(ctx: &AppContext) -> Result<(), WebError> {
    validate_controllers_in(ctx, &sorted_controllers())
}

/// The controllers to mount: `Some(names)` selects by `ControllerDescriptor::name`
/// (the `@WebMvcTest(SomeController)` analogue), `None` takes the whole slice.
/// Unknown names are reported rather than ignored — a slice that silently mounts
/// nothing would "pass" while serving no route (same posture as plan D2).
#[must_use]
pub fn selected_controllers(include: Option<&[&str]>) -> Vec<&'static ControllerDescriptor> {
    let all = sorted_controllers();
    match include {
        None => all,
        Some(names) => all
            .into_iter()
            .filter(|c| names.contains(&c.name))
            .collect(),
    }
}

/// The names in this binary's controller slice (diagnostics + the harness's
/// unknown-name error).
#[must_use]
pub fn controller_names() -> Vec<&'static str> {
    sorted_controllers().iter().map(|c| c.name).collect()
}

fn validate_controllers_in(
    ctx: &AppContext,
    controllers: &[&'static ControllerDescriptor],
) -> Result<(), WebError> {
    for c in controllers {
        for inj in c.injected {
            if !(inj.present)(ctx) {
                return Err(WebError::UnregisteredInjection {
                    controller: c.name,
                    component: (inj.display)(),
                });
            }
        }
    }
    Ok(())
}

/// Validate the controller graph, then assemble + layer it. The
/// `ContextLayer`'s propagator policy comes from the bound `ContextConfig`
/// component (`context.propagation.*`, increment 11) — serde defaults make
/// an absent section behave exactly as the pre-11 hardcoded default.
/// OTel span creation ships under the `otel` feature (increment 8);
/// `AuthLayer` was deliberately never built (extractors + HLD-01 N5,
/// increment 9/11 reconciliation). Returns the state-erased `Router`
/// ready to serve (LLD-03 §3).
pub fn build_root_router(ctx: Arc<AppContext>) -> Result<Router<()>, WebError> {
    build_root_router_selecting(ctx, None)
}

/// [`build_root_router`] for a controller subset (the per-`@WebMvcTest` shape
/// `rust-boot-test` serves): validation and assembly both cover only the
/// selected controllers, so a pruned collaborator of a *different* controller
/// is not an error.
pub fn build_root_router_selecting(
    ctx: Arc<AppContext>,
    include: Option<&[&str]>,
) -> Result<Router<()>, WebError> {
    let mounted = selected_controllers(include);
    validate_controllers_in(&ctx, &mounted)?;
    // Inbound deadline (ADR-0025): opt-in, read from the merged config like
    // the hardening policy (link-independent, ADR-0023's rationale).
    let request_timeout = ServerConfig::from_config(ctx.config())?.request_timeout();
    // Layer order (outermost → inner): ContextLayer runs first so the request
    // context task-local is established for the router + fallback below.
    #[allow(unused_mut)] // `mut` is only written under the otel feature
    let mut layer = ContextLayer::new(
        ctx.get::<rust_boot_core::ContextConfig>()
            .map(|c| DefaultPropagator::with_policy(c.propagation.clone()))
            .unwrap_or_default(),
    );
    // The span's `service` field comes from the bound observability config
    // (the #[config] component exists because the otel feature links the
    // crate). Absent/malformed section ⇒ all defaults, never an error.
    #[cfg(feature = "otel")]
    {
        if let Some(cfg) = ctx.get::<rust_boot_observability::ObservabilityConfig>() {
            layer = layer.with_service(cfg.service_name.clone());
        }
    }
    let state = AppState { ctx };
    let router = assemble_router_selecting(&state.ctx, None, include)
        .fallback(not_found_fallback)
        // Layer order inside-out: ProblemLayer normalizes any non-problem error
        // (axum's own extractor/405 rejections); ContextLayer runs outside it so
        // the correlation echo lands on the *rewritten* response.
        .layer(crate::problem::ProblemLayer::new());
    // The deadline sits inside ContextLayer (the 504 keeps the correlation
    // echo) and outside the router (extraction + handler are covered).
    let router = match request_timeout {
        Some(timeout) => router.layer(RequestTimeoutLayer::new(timeout)),
        None => router,
    };
    Ok(router.layer(layer).with_state(state))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_boot_core::AppContext;

    /// A component that is never registered, to exercise the absent-probe.
    struct NotRegistered;

    /// A malformed `server.*` section aborts startup at router build time
    /// (proves the deadline config is actually read, ADR-0025).
    #[test]
    fn build_root_router_rejects_malformed_server_config() {
        let config = rust_boot_core::Config::builder()
            .no_process_env()
            .no_process_args()
            .toml_str("[server]\nrequest-timeout-ms = \"soon\"")
            .build()
            .unwrap();
        let ctx = Arc::new(AppContext::builder().config(config).build().unwrap());
        assert!(matches!(
            build_root_router(ctx),
            Err(WebError::InvalidConfig {
                section: "server",
                ..
            })
        ));
    }

    fn empty_ctx() -> AppContext {
        let config = rust_boot_core::Config::builder()
            .no_process_env()
            .no_process_args()
            .build()
            .expect("isolated config builds");
        AppContext::builder()
            .config(config)
            .build()
            .expect("empty graph builds")
    }

    /// Increment 11: `context.propagation.*` config reaches the router's
    /// ContextLayer. `echo = false` must suppress the response echo header
    /// (default config keeps echoing) — asserted via the always-present
    /// ContextLayer path (the 404 fallback also runs inside the layer).
    #[tokio::test]
    async fn build_root_router_honours_context_config() {
        use rust_boot_core::context::CORRELATION_HEADER;
        let config = rust_boot_core::Config::builder()
            .no_process_env()
            .no_process_args()
            .toml_str("[context.propagation.correlation]\necho = false")
            .build()
            .unwrap();
        let ctx = Arc::new(
            AppContext::builder()
                .config(config)
                .build()
                .expect("ContextConfig binds"),
        );
        // sanity: the component itself carries the value
        assert!(
            !ctx.get::<rust_boot_core::ContextConfig>()
                .unwrap()
                .propagation
                .correlation
                .echo
        );
        let app = build_root_router(ctx).unwrap();
        let resp = tower::ServiceExt::oneshot(
            app,
            axum::http::Request::builder()
                .uri("/nope")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
        assert_eq!(resp.status(), axum::http::StatusCode::NOT_FOUND);
        assert!(
            resp.headers().get(CORRELATION_HEADER).is_none(),
            "echo=false from config must suppress the header"
        );

        // default config (no section) ⇒ echo stays on
        let app2 = build_root_router(Arc::new(empty_ctx())).unwrap();
        let resp2 = tower::ServiceExt::oneshot(
            app2,
            axum::http::Request::builder()
                .uri("/nope")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
        assert!(resp2.headers().get(CORRELATION_HEADER).is_some());
    }

    #[test]
    fn assemble_router_without_controllers_yields_empty_router() {
        let ctx = empty_ctx();
        let router = assemble_router(&ctx, None);
        // Deterministic: no controllers registered in *this* crate's slice.
        let _ = router;
    }

    #[test]
    fn sorted_controllers_is_deterministic() {
        let a = sorted_controllers();
        let b = sorted_controllers();
        let names_a: Vec<&str> = a.iter().map(|c| c.name).collect();
        let names_b: Vec<&str> = b.iter().map(|c| c.name).collect();
        assert_eq!(names_a, names_b);
    }

    /// The probe contract: `get::<T>()` misses for an unregistered type, so a
    /// presence fn built from it returns false.
    #[test]
    fn injection_probe_detects_absent_component() {
        let ctx = empty_ctx();
        let inj = Injection {
            display: || std::any::type_name::<NotRegistered>(),
            type_id: || std::any::TypeId::of::<NotRegistered>(),
            present: |c| c.get::<NotRegistered>().is_some(),
        };
        assert!(!(inj.present)(&ctx));
    }
}
