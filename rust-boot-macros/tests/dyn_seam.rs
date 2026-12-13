//! Trait-object DI seam (ADR-0019): `register_dyn::<dyn Trait + Send + Sync>`
//! satisfies `Arc<dyn Trait + Send + Sync>` constructor deps, enabling mock
//! substitution without string qualifiers.

use rust_boot_core::{AppContext, Config, ContextError};
use rust_boot_macros::component;
use std::sync::Arc;

trait Repo: Send + Sync {
    fn label(&self) -> &'static str;
}

struct RealRepo;
impl Repo for RealRepo {
    fn label(&self) -> &'static str {
        "real"
    }
}

struct MockRepo;
impl Repo for MockRepo {
    fn label(&self) -> &'static str {
        "mock"
    }
}

struct Service {
    repo: Arc<dyn Repo + Send + Sync>,
}

#[component]
impl Service {
    pub fn new(repo: Arc<dyn Repo + Send + Sync>) -> Self {
        Service { repo }
    }
}

fn isolated() -> Config {
    Config::builder()
        .no_process_env()
        .no_process_args()
        .build()
        .expect("config builds")
}

#[test]
fn mock_is_substituted_via_register_dyn() {
    let ctx = AppContext::builder()
        .config(isolated())
        .register_dyn::<dyn Repo + Send + Sync>(Arc::new(MockRepo))
        .build()
        .expect("context builds");

    let svc = ctx.get::<Service>().expect("Service wired");
    assert_eq!(svc.repo.label(), "mock");

    let repo = ctx
        .get_dyn::<dyn Repo + Send + Sync>()
        .expect("trait object registered");
    assert_eq!(repo.label(), "mock");
    // the concrete impl was never registered as a component
    assert!(ctx.get::<MockRepo>().is_none());
}

#[test]
fn missing_trait_object_is_a_named_startup_error() {
    let err = AppContext::builder()
        .config(isolated())
        .build()
        .expect_err("unregistered dyn Repo must fail");
    match &err {
        ContextError::Missing { component, dep } => {
            assert!(component.ends_with("Service"), "component was: {component}");
            assert!(dep.contains("Repo"), "dep was: {dep}");
        }
        other => panic!("expected Missing, got {other:?}"),
    }
}

#[test]
fn duplicate_trait_object_registration_is_rejected() {
    let err = AppContext::builder()
        .config(isolated())
        .register_dyn::<dyn Repo + Send + Sync>(Arc::new(MockRepo))
        .register_dyn::<dyn Repo + Send + Sync>(Arc::new(RealRepo))
        .build()
        .expect_err("duplicate dyn registration must fail");
    assert!(
        matches!(err, ContextError::Duplicate { .. }),
        "unexpected error: {err}"
    );
}
