//! The increment-5 surface: a bound config struct, a concrete service, and a
//! trait boundary for the ADR-0019 seam.

use std::sync::Arc;

use rust_boot_framework::{component, config};

/// Bound from `app.*` config and injected as a concrete component.
#[config(prefix = "app")]
#[derive(Debug, serde::Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub greeting: String,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            greeting: "hello from rust-boot".into(),
        }
    }
}

/// A concrete service (registered eagerly as a `#[component]`).
pub struct Greeter {
    cfg: Arc<AppConfig>,
}

#[component]
impl Greeter {
    #[allow(clippy::new_without_default)]
    pub fn new(cfg: Arc<AppConfig>) -> Self {
        Self { cfg }
    }
    pub fn greet(&self, name: &str) -> String {
        format!("{}, {}!", self.cfg.greeting, name)
    }
}

/// A trait boundary the handler depends on dynamically (ADR-0019). Tests can
/// swap this for a `mockall` mock via `register_dyn` — no concrete coupling.
pub trait Clock: Send + Sync {
    fn label(&self) -> &'static str;
}

pub struct UtcClock;

impl Clock for UtcClock {
    fn label(&self) -> &'static str {
        "utc-clock"
    }
}

#[derive(Clone, serde::Serialize)]
pub struct Message {
    pub text: String,
}

/// CGU anchor — see [`crate::pin_registrations`]. `#[component]` emitted
/// `Greeter`'s descriptor into this module's object file.
pub(crate) fn pin() {}
