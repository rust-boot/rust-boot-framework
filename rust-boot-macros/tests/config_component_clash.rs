//! A `#[config]` struct and a `#[component]` may not share a name
//! (ADR-0008/0014). Isolated in its own integration-test crate.

use rust_boot_core::{component, config, AppContext, Config};

#[config]
#[derive(serde::Deserialize, Default)]
#[serde(default)]
#[allow(dead_code)]
struct Clash {
    value: u32,
}

#[component]
impl Clash {
    pub fn new() -> Self {
        Self::default()
    }
}

#[test]
fn config_name_colliding_with_component_name_fails_at_startup() {
    let config = Config::builder()
        .no_process_env()
        .no_process_args()
        .build()
        .expect("config builds");
    let err = AppContext::builder()
        .config(config)
        .build()
        .expect_err("config/component name collision must fail");
    let msg = err.to_string();
    assert!(
        msg.contains("duplicate component") && msg.contains("Clash"),
        "unexpected error: {msg}"
    );
}
