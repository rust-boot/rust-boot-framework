//! Happy path: components register, validate, and construct in dependency order.
#![allow(clippy::new_without_default)] // Repo fixture: `new()` is the constructor the macro inspects, not a user-facing API that needs Default.

use rust_boot_core::{component_descriptors, AppContext};
use rust_boot_macros::component;
use std::sync::Arc;

pub struct Repo;

#[component]
impl Repo {
    pub fn new() -> Self {
        Repo
    }
}

pub struct Service {
    pub repo: Arc<Repo>,
}

#[component]
impl Service {
    pub fn new(repo: Arc<Repo>) -> Self {
        Service { repo }
    }
}

pub struct Controller {
    pub service: Arc<Service>,
}

#[component]
impl Controller {
    pub fn new(service: Arc<Service>) -> Self {
        Controller { service }
    }
}

#[test]
fn builds_and_wires_singletons() {
    let ctx = AppContext::build().expect("context should build");

    let repo = ctx.get::<Repo>().expect("Repo");
    let service = ctx.get::<Service>().expect("Service");
    let controller = ctx.get::<Controller>().expect("Controller");

    // singleton semantics: one shared instance per component
    assert!(Arc::ptr_eq(&service.repo, &repo));
    assert!(Arc::ptr_eq(&controller.service, &service));
}

#[test]
fn descriptors_are_sorted_and_complete() {
    let names: Vec<&str> = component_descriptors()
        .iter()
        .map(|d| d.type_name)
        .collect();
    assert_eq!(
        names,
        vec!["happy::Controller", "happy::Repo", "happy::Service"]
    );

    let service = component_descriptors()
        .into_iter()
        .find(|d| d.type_name == "happy::Service")
        .expect("Service descriptor");
    let deps: Vec<&str> = service.deps.iter().map(|d| (d.type_name)()).collect();
    assert_eq!(deps, vec!["happy::Repo"]);
}

#[test]
fn lookups() {
    let ctx = AppContext::build().unwrap();
    assert!(ctx.get::<Repo>().is_some());
    assert!(ctx.get::<Controller>().is_some());
    // a type that was never registered is absent
    struct NotRegistered;
    assert!(ctx.get::<NotRegistered>().is_none());
}
