//! Duplicate `#[config]` registration (same TypeId twice) must fail at startup
//! (ADR-0008/0014).
//!
//! Isolated in its own integration-test crate so the intentional duplicate does
//! not pollute the shared `linkme` slice of other test binaries.

use std::any::TypeId;
use std::sync::Arc;

use rust_boot_core::{AppContext, Config, ConfigComponentDescriptor, CONFIG_COMPONENTS};

#[rust_boot_core::__private::linkme::distributed_slice(CONFIG_COMPONENTS)]
#[linkme(crate = ::rust_boot_core::__private::linkme)]
static DESC_1: &'static ConfigComponentDescriptor = &ConfigComponentDescriptor {
    type_name: "config_duplicate::DupConfig",
    prefix: "",
    type_id: || TypeId::of::<DupConfig>(),
    make: |_| Ok(Arc::new(DupConfig::default())),
};

#[rust_boot_core::__private::linkme::distributed_slice(CONFIG_COMPONENTS)]
#[linkme(crate = ::rust_boot_core::__private::linkme)]
static DESC_2: &'static ConfigComponentDescriptor = &ConfigComponentDescriptor {
    type_name: "config_duplicate::DupConfig",
    prefix: "",
    type_id: || TypeId::of::<DupConfig>(),
    make: |_| Ok(Arc::new(DupConfig::default())),
};

#[derive(serde::Deserialize, Default)]
#[allow(dead_code)]
struct DupConfig {
    value: String,
}

#[test]
fn duplicate_config_type_ids_fail_at_startup() {
    let config = Config::builder()
        .no_process_env()
        .no_process_args()
        .build()
        .expect("config builds");
    let err = AppContext::builder()
        .config(config)
        .build()
        .expect_err("duplicate config TypeIds must fail");
    let msg = err.to_string();
    assert!(
        msg.contains("duplicate component") && msg.contains("DupConfig"),
        "unexpected error: {msg}"
    );
}
