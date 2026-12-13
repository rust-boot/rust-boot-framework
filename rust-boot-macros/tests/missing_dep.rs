//! ADR-0014: a missing dependency is a named startup error.

use rust_boot_core::{AppContext, ContextError};
use rust_boot_macros::component;
use std::sync::Arc;

/// Exists as a type but is never registered with `#[component]`.
pub struct Unregistered;

pub struct NeedsIt {
    pub _u: Arc<Unregistered>,
}

#[component]
impl NeedsIt {
    pub fn new(u: Arc<Unregistered>) -> Self {
        NeedsIt { _u: u }
    }
}

#[test]
fn missing_dependency_is_a_named_startup_error() {
    let err = AppContext::build().unwrap_err();
    match &err {
        ContextError::Missing { component, dep } => {
            assert!(component.ends_with("NeedsIt"), "component was: {component}");
            assert!(dep.ends_with("Unregistered"), "dep was: {dep}");
        }
        other => panic!("expected Missing, got {other:?}"),
    }
    // diagnostics must be actionable (ADR-0014)
    let msg = err.to_string();
    assert!(msg.contains("NeedsIt"), "message was: {msg}");
    assert!(msg.contains("Unregistered"), "message was: {msg}");
}
