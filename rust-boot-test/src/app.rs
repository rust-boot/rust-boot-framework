//! [`TestApp`] — a partial-context builder with harness defaults.

use std::any::{Any, TypeId};
use std::sync::Arc;

use rust_boot_core::{AppContext, Config, ConfigBuilder, ContextBuilder, Dependency};

use crate::harness::test_config;
use crate::harness::HarnessError;

/// Builds an [`AppContext`] for a test: isolated config, explicit
/// substitutions, and (with the `web` feature) graph slicing.
///
/// Unlike `AppContext::builder()`, a `TestApp` never reads the ambient
/// environment or `application.toml` ([`test_config`]) — the difference between
/// "passed on my machine" and a reproducible failure.
///
/// ```ignore
/// let ctx = TestApp::new()
///     .toml("[mailer]\nenabled = false")
///     .replace::<Mailer>(Arc::new(FakeMailer))
///     .build()?;
/// ```
pub struct TestApp {
    builder: ContextBuilder,
    config: ConfigBuilder,
    /// Controllers to mount, set by `web_slice_to` (`TestApp::web_slice_to`,
    /// which exists only under the `web` feature)
    /// (`None` = every controller in the binary). Read by `serve()` (web
    /// feature); harmless otherwise.
    #[allow(dead_code)] // unused when the `web` feature is off
    pub(crate) controller_filter: Option<Vec<String>>,
}

impl Default for TestApp {
    fn default() -> Self {
        Self::new()
    }
}

impl TestApp {
    /// An empty harness with fully isolated config.
    #[must_use]
    pub fn new() -> Self {
        Self {
            builder: AppContext::builder(),
            config: test_config(),
            controller_filter: None,
        }
    }

    /// Start from an already-built config — the escape hatch for a test that
    /// *means* to read real files/env/args (precedence coverage). Note that
    /// `toml`/`env_pair` then apply to the harness's own isolated builder, which
    /// is discarded: prefer `Config::builder()` in that case.
    #[must_use]
    pub fn with_config(config: Config) -> Self {
        Self {
            builder: AppContext::builder().config(config),
            config: test_config(),
            controller_filter: None,
        }
    }

    /// Add a TOML source to the isolated config.
    #[must_use]
    pub fn toml(mut self, toml: &str) -> Self {
        self.config = self.config.toml_str(toml);
        self
    }

    /// Add a YAML source to the isolated config.
    #[must_use]
    pub fn yaml(mut self, yaml: &str) -> Self {
        self.config = self.config.yaml_str(yaml);
        self
    }

    /// Inject one `RUST_BOOT_`-prefixed env-style pair (outranks TOML, so a test
    /// can pin a value a config layer would otherwise set).
    #[must_use]
    pub fn env_pair(mut self, key: &str, value: &str) -> Self {
        self.config = self.config.env_pair(key, value);
        self
    }

    /// Set the active profile (affects only file sources, which the harness
    /// disables by default — meaningful with [`with_config`](Self::with_config)).
    #[must_use]
    pub fn profile(mut self, profile: &str) -> Self {
        self.config = self.config.profile(profile);
        self
    }

    /// Register a pre-built leaf (mirrors `ContextBuilder::register`).
    #[must_use]
    pub fn register<T: Any + Send + Sync>(self, instance: Arc<T>) -> Self {
        Self {
            builder: self.builder.register(instance),
            config: self.config,
            controller_filter: self.controller_filter,
        }
    }

    /// Register a trait-object leaf (mirrors `ContextBuilder::register_dyn`,
    /// ADR-0019) — the `mockall` substitution seam.
    #[must_use]
    pub fn register_dyn<T>(self, instance: Arc<T>) -> Self
    where
        T: 'static + Send + Sync + ?Sized,
    {
        Self {
            builder: self.builder.register_dyn(instance),
            config: self.config,
            controller_filter: self.controller_filter,
        }
    }

    /// The `@MockBean` form: this instance is the graph's only `T`, whatever a
    /// `#[component]`, `#[config]`, or autoconfigure module would have built
    /// (increment-12 plan D1).
    #[must_use]
    pub fn replace<T: Any + Send + Sync>(self, instance: Arc<T>) -> Self {
        Self {
            builder: self.builder.replace(instance),
            config: self.config,
            controller_filter: self.controller_filter,
        }
    }

    /// Trait-object variant of [`replace`](Self::replace) — the mock seam for
    /// `Inject<dyn Trait + Send + Sync>` edges.
    #[must_use]
    pub fn replace_dyn<T>(self, instance: Arc<T>) -> Self
    where
        T: 'static + Send + Sync + ?Sized,
    {
        Self {
            builder: self.builder.replace_dyn(instance),
            config: self.config,
            controller_filter: self.controller_filter,
        }
    }

    /// Drop `T` from the graph. A surviving component that injects it fails with
    /// a named [`ContextError`](rust_boot_core::ContextError::Missing) — pruning
    /// never hides a hole — and excluding a type nothing provides is an error
    /// too (plan D2).
    #[must_use]
    pub fn without<T: 'static>(self) -> Self {
        Self {
            builder: self.builder.exclude::<T>(),
            config: self.config,
            controller_filter: self.controller_filter,
        }
    }

    /// `Dependency`-form of [`without`](Self::without).
    #[must_use]
    pub fn without_type(self, dep: Dependency) -> Self {
        Self {
            builder: self.builder.exclude_type(dep),
            config: self.config,
            controller_filter: self.controller_filter,
        }
    }

    /// `TypeId`-form of [`without`](Self::without) for a runtime-discovered
    /// component (what a slicing engine computes).
    #[must_use]
    pub fn without_id(self, type_id: TypeId, type_name: &'static str) -> Self {
        Self {
            builder: self.builder.exclude_id(type_id, type_name),
            config: self.config,
            controller_filter: self.controller_filter,
        }
    }

    /// Keep only what `seeds` needs transitively, pruning every other
    /// `#[component]` (HLD-03 §6 tier b). Config structs and this harness's own
    /// registrations are never pruned: the first are declared inputs, the second
    /// were explicitly asked for by the test.
    #[must_use]
    pub fn slice_to(self, seeds: impl IntoIterator<Item = TypeId>) -> Self {
        let seeds: Vec<TypeId> = seeds.into_iter().collect();
        Self {
            builder: crate::slice::prune_to(self.builder, &seeds),
            config: self.config,
            controller_filter: self.controller_filter,
        }
    }

    /// Prune the graph to what the binary's controllers inject (the
    /// `@WebMvcTest` analogue).
    #[cfg(feature = "web")]
    pub fn web_slice(self) -> Result<Self, HarnessError> {
        Ok(self.slice_to(crate::slice::web_slice_seeds()?))
    }

    /// Prune to a named subset of controllers, by descriptor name. An unknown
    /// name is an error rather than a slice that silently tests nothing.
    #[cfg(feature = "web")]
    pub fn web_slice_to(mut self, names: &[&str]) -> Result<Self, HarnessError> {
        let seeds = crate::slice::controller_seeds(names)?;
        self.builder = crate::slice::prune_to(self.builder, &seeds);
        // Pruning the graph is only half of a `@WebMvcTest(SomeController)`:
        // the other half is not mounting the controllers that were left out,
        // or their (now-absent) injections would fail validation.
        self.controller_filter = Some(names.iter().map(|n| (*n).to_string()).collect());
        Ok(self)
    }

    /// Assemble (and prune) the graph.
    pub fn build(self) -> Result<Arc<AppContext>, HarnessError> {
        let Self {
            builder, config, ..
        } = self;
        Ok(Arc::new(builder.config(config.build()?).build()?))
    }
}
