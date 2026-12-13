//! Duplicate component registration with the same TypeId and qualifier name
//! must fail at startup with ContextError::Duplicate.

use std::any::TypeId;
use std::sync::Arc;

use rust_boot_core::{AppContext, ComponentDescriptor, ContextError, COMPONENTS};

struct Service;

#[rust_boot_core::__private::linkme::distributed_slice(COMPONENTS)]
#[linkme(crate = ::rust_boot_core::__private::linkme)]
static DESC_1: &'static ComponentDescriptor = &ComponentDescriptor {
    type_name: "duplicate_component::Service",
    type_id: || TypeId::of::<Service>(),
    deps: &[],
    make: |_| Ok(Arc::new(Service)),
    as_lifecycle: None,
};

#[rust_boot_core::__private::linkme::distributed_slice(COMPONENTS)]
#[linkme(crate = ::rust_boot_core::__private::linkme)]
static DESC_2: &'static ComponentDescriptor = &ComponentDescriptor {
    type_name: "duplicate_component::Service",
    type_id: || TypeId::of::<Service>(),
    deps: &[],
    make: |_| Ok(Arc::new(Service)),
    as_lifecycle: None,
};

#[test]
fn duplicate_components_are_rejected() {
    let err = AppContext::build().unwrap_err();
    match &err {
        ContextError::Duplicate { name } => {
            assert_eq!(name, "duplicate_component::Service")
        }
        other => panic!("expected Duplicate, got {other:?}"),
    }
}
