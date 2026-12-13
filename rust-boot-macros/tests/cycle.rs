//! ADR-0014: a dependency cycle is rejected with the cycle path.

use rust_boot_core::{AppContext, ContextError};
use rust_boot_macros::component;
use std::sync::Arc;

pub struct A;
pub struct B;

#[component]
impl A {
    pub fn new(_b: Arc<B>) -> Self {
        A
    }
}

#[component]
impl B {
    pub fn new(_a: Arc<A>) -> Self {
        B
    }
}

#[test]
fn cycle_is_reported_with_path() {
    let err = AppContext::build().unwrap_err();
    match &err {
        ContextError::Cycle { path } => {
            // deterministic: descs sorted by type name → DFS starts at A
            assert_eq!(path, "cycle::A -> cycle::B -> cycle::A");
        }
        other => panic!("expected Cycle, got {other:?}"),
    }
}
