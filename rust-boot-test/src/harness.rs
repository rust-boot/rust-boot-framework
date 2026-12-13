//! Deterministic config + the harness error type.

use rust_boot_core::{Config, ConfigBuilder, ConfigError, ContextError};

/// The harness's error: config/graph failures verbatim, plus the one thing
/// only the harness can get wrong (a slice naming a controller that isn't in
/// the binary).
#[derive(Debug, thiserror::Error)]
pub enum HarnessError {
    /// Config merge/bind failed (`ConfigBuilder::build`).
    #[error(transparent)]
    Config(#[from] ConfigError),

    /// Graph validation or construction failed (exclusion, missing edge,
    /// duplicate, cycle — ADR-0014 semantics are unchanged by slicing).
    #[error(transparent)]
    Context(#[from] ContextError),

    /// `web_slice_to` named a controller this binary does not contain. Typed
    /// as an error rather than silently pruning nothing: a typo'd slice would
    /// otherwise "pass" while testing an unintended graph (same reasoning as
    /// `ContextError::UnknownExclusion`, plan D2).
    #[error("no controller `{name}` in this binary (known: {known})")]
    UnknownController { name: String, known: String },

    /// Router assembly failed (controller validation) — `web` feature only.
    #[cfg(feature = "web")]
    #[error(transparent)]
    Web(#[from] rust_boot_web::WebError),
}

/// A [`ConfigBuilder`] with **no** ambient input: no config files, no process
/// env, no CLI args. The starting point of every harness test.
///
/// This is the guarantee the hand-rolled helpers in the other crates were
/// approximating: `Config::builder()` merges `application.toml` from the cwd by
/// default, so omitting `no_files()` leaves a test dependent on which directory
/// `cargo test` happened to run in (increment-12 plan D6).
#[must_use]
pub fn test_config() -> ConfigBuilder {
    Config::builder()
        .no_files()
        .no_process_env()
        .no_process_args()
}

/// [`test_config`] built eagerly — for tests that need a plain `Config` rather
/// than the [`TestApp`](crate::TestApp) builder.
///
/// # Panics
/// Only if a *default* config fails to build, which cannot happen with no
/// sources at all; kept as an assertion rather than a `Result` so the helper
/// stays usable in `fn` position.
#[must_use]
pub fn isolated_config() -> Config {
    test_config()
        .build()
        .expect("an empty, fully isolated config always builds")
}
