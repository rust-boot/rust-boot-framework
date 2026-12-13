//! ADR-0014: a self-cycle is rejected too.

use rust_boot_core::{AppContext, ContextError};
use rust_boot_macros::component;
use std::sync::Arc;

pub struct Loopy;

#[component]
impl Loopy {
    pub fn new(_me: Arc<Loopy>) -> Self {
        Loopy
    }
}

#[test]
fn self_cycle_is_reported() {
    let err = AppContext::build().unwrap_err();
    match &err {
        ContextError::Cycle { path } => assert_eq!(path, "self_cycle::Loopy -> self_cycle::Loopy"),
        other => panic!("expected Cycle, got {other:?}"),
    }
}
