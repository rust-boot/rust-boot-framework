//! Actionable, named startup diagnostics (ADR-0014).

/// Errors produced while validating and constructing the application context.
///
/// ADR-0014: cross-crate graph problems cannot be `compile_error!`s (linkme
/// assembles at link time), so `AppContext::build` is the mandatory startup
/// backstop and must fail fast with a *named* error before any side effect.
#[derive(Debug, thiserror::Error)]
pub enum ContextError {
    /// Two `#[component]`s registered the same fully-qualified type, or a
    /// config struct and a component share a `TypeId` (ADR-0008).
    #[error("duplicate component `{name}`")]
    Duplicate { name: String },

    /// A component depends on a name that is not registered anywhere.
    #[error("component `{component}` requires `{dep}`, which is not registered (#[component], #[config], or ContextBuilder::register/register_dyn)")]
    Missing { component: String, dep: String },

    /// Dependency cycle; `path` shows the cycle (e.g. `A -> B -> A`).
    #[error("dependency cycle: {path}")]
    Cycle { path: String },

    /// A dependency vanished between validation and construction. Unreachable
    /// unless the framework itself has a bug (construction order violated).
    #[error(
        "failed to construct `{component}`: dependency `{dep}` missing from store (framework bug)"
    )]
    Construct { component: String, dep: String },

    /// A [`crate::Lifecycle::start`] hook failed. Already-started components
    /// are stopped (reverse order) before this error is returned.
    #[error("component `{component}` failed to start: {reason}")]
    StartFailed { component: String, reason: String },

    /// A [`crate::Lifecycle::stop`] hook failed. Shutdown continues through
    /// the remaining components regardless; the first failure is returned.
    #[error("component `{component}` failed to stop: {reason}")]
    StopFailed { component: String, reason: String },

    /// Loading or binding configuration failed (figment load/extract).
    #[error("configuration error: {reason}")]
    Config { reason: String },

    /// A [`crate::ContextBuilder::exclude`] named a type that no source
    /// supplies and no `replace` provides — almost always a typo'd test slice
    /// (increment-12 plan D2: a silently ineffective exclusion would let tests
    /// pass that prove nothing).
    #[error("cannot exclude `{name}`: no component, config struct, or registration provides it")]
    UnknownExclusion { name: String },
}

impl ContextError {
    /// Helper for the generated code / build pipeline.
    pub fn duplicate(name: &str) -> Self {
        Self::Duplicate {
            name: name.to_string(),
        }
    }

    /// Helper for the generated code / build pipeline.
    pub fn missing(component: &str, dep: &str) -> Self {
        Self::Missing {
            component: component.to_string(),
            dep: dep.to_string(),
        }
    }

    /// Helper for graph exclusion (`ContextBuilder::exclude`).
    pub fn excluded(name: &str) -> Self {
        Self::UnknownExclusion {
            name: name.to_string(),
        }
    }

    /// Helper: formats the cycle path as `A -> B -> A`.
    pub fn cycle(path: impl IntoIterator<Item = impl AsRef<str>>) -> Self {
        let path = path
            .into_iter()
            .map(|s| s.as_ref().to_string())
            .collect::<Vec<_>>()
            .join(" -> ");
        Self::Cycle { path }
    }

    /// Helper for the generated `make` functions.
    pub fn construct(component: &str, dep: &str) -> Self {
        Self::Construct {
            component: component.to_string(),
            dep: dep.to_string(),
        }
    }

    /// Helper for lifecycle orchestration.
    pub fn start_failed(component: &str, reason: &str) -> Self {
        Self::StartFailed {
            component: component.to_string(),
            reason: reason.to_string(),
        }
    }

    /// Helper for lifecycle orchestration.
    pub fn stop_failed(component: &str, reason: &str) -> Self {
        Self::StopFailed {
            component: component.to_string(),
            reason: reason.to_string(),
        }
    }

    /// Helper for config load/binding failures.
    pub fn config(reason: &str) -> Self {
        Self::Config {
            reason: reason.to_string(),
        }
    }
}
