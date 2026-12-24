//! Compile-time component registry and application context.
//!
//! Binding decisions: ADR-0003 (compile-time DI), ADR-0007 (`linkme`
//! distributed slices), ADR-0008 (`TypeId` store, internal-only, write-once),
//! ADR-0014 (two-tier validation: rustc intra-crate, startup backstop for the
//! whole graph).

use std::any::{Any, TypeId};
use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;

use linkme::distributed_slice;

use crate::config::{config_component_descriptors, Config};
use crate::error::ContextError;
use crate::lifecycle::Lifecycle;

const WHITE: u8 = 0;
const GRAY: u8 = 1;
const BLACK: u8 = 2;

/// A dependency required by a component (TypeId-only DI, ADR-0008).
#[derive(Clone, Copy, Debug)]
pub struct Dependency {
    /// Function returning the concrete TypeId of the required component.
    pub type_id: fn() -> TypeId,
    /// Function returning the type path, used only for error messages.
    pub type_name: fn() -> &'static str,
}

impl Dependency {
    /// Const constructor for a `T`-derived condition/exclusion entry (the same
    /// shape `#[component]` emits for constructor edges). `?Sized` so trait
    /// objects (`dyn SomeTrait + Send + Sync`) are nameable — the ADR-0019 seam.
    pub const fn of<T: 'static + ?Sized>() -> Self {
        Self {
            type_id: TypeId::of::<T>,
            type_name: || std::any::type_name::<T>(),
        }
    }
}

impl PartialEq for Dependency {
    fn eq(&self, other: &Self) -> bool {
        (self.type_id)() == (other.type_id)()
    }
}

impl Eq for Dependency {}

/// Upcast from an erased component instance to its [`Lifecycle`] hooks.
///
/// Emitted by `#[component(lifecycle)]` as a plain `fn` pointer (kept
/// const-constructible, ADR-0007). Aliased to keep [`ComponentDescriptor`]
/// readable and to silence clippy `type_complexity`.
pub type LifecycleUpcast = fn(&Arc<dyn Any + Send + Sync>) -> Option<Arc<dyn Lifecycle>>;

/// Metadata + factory for one `#[component]`.
///
/// Must stay const-constructible (ADR-0007): string metadata plus a plain
/// `fn` pointer emitted by `#[component]` (ADR-0018's `#[transactional]` and
/// ADR-0011's controller metadata use the same pattern).
pub struct ComponentDescriptor {
    /// Fully-qualified type name (`module_path!()::Type`) for diagnostics and
    /// the actuator `/components` endpoint.
    pub type_name: &'static str,
    /// Function returning the concrete TypeId of this component.
    pub type_id: fn() -> TypeId,
    /// Dependencies this component depends on (constructor injection).
    pub deps: &'static [Dependency],
    /// Factory: constructs the component from already-constructed deps.
    /// Called exactly once, in topological order, during [`AppContext::build`].
    pub make: fn(&Store) -> Result<Arc<dyn Any + Send + Sync>, ContextError>,
    /// Upcast to the component's [`Lifecycle`] impl, emitted only for
    /// `#[component(lifecycle)]`. `None` for plain components.
    pub as_lifecycle: Option<LifecycleUpcast>,
}

/// Every registered `#[component]` descriptor (ADR-0007).
///
/// Assembled by the linker from `#[distributed_slice]` registrations emitted by
/// the macro; read lazily; **order is unspecified** — always go through
/// [`component_descriptors`] for a deterministic view.
#[allow(unsafe_code)]
#[distributed_slice]
pub static COMPONENTS: [&'static ComponentDescriptor];

/// All registered descriptors, sorted by type name (deterministic iteration).
///
/// This is also what the actuator `/components` endpoint enumerates (reading
/// descriptor metadata rather than downcasting component instances).
pub fn component_descriptors() -> Vec<&'static ComponentDescriptor> {
    let mut v: Vec<&'static ComponentDescriptor> = COMPONENTS.iter().copied().collect();
    v.sort_by(|a, b| a.type_name.cmp(b.type_name));
    v
}

/// The write-once singleton store (ADR-0008, extended by ADR-0019).
///
/// **Framework-internal.** User code never queries it: dependencies arrive via
/// constructor injection, and handlers via `Inject<T>` (ADR-0011). Concrete
/// components live in `map` (keyed by the inner type's `TypeId`); trait-object
/// registrations (ADR-0019) live in a disjoint `dyn_map`, keyed by the trait
/// object's own `TypeId` (`TypeId::of::<Concrete>()` never equals
/// `TypeId::of::<dyn Trait + Send + Sync>()`).
pub struct Store {
    map: HashMap<TypeId, Arc<dyn Any + Send + Sync>>,
    dyn_map: HashMap<TypeId, Box<dyn Any + Send + Sync>>,
}

impl Store {
    fn new() -> Self {
        Self {
            map: HashMap::new(),
            dyn_map: HashMap::new(),
        }
    }

    fn insert(&mut self, instance: Arc<dyn Any + Send + Sync>) {
        // The key must be the CONCRETE inner type's `TypeId` (what
        // `TypeId::of::<T>()` yields in `get`). Two traps, both real:
        //  - `instance.type_id()` resolves via autoref to `Any::type_id(&Arc<…>)`
        //    (the wrapper's id) because `Any` is in scope;
        //  - `&instance` coerced to `&(dyn Any + …)` also wraps the ARC, since
        //    `Arc<dyn Any + Send + Sync>` is itself `Any`.
        // Deref through the Arc explicitly so `type_id()` hits the inner value.
        let erased: &(dyn Any + Send + Sync) = &*instance;
        self.map.insert(erased.type_id(), instance);
    }

    /// Insert a trait-object registration (ADR-0019). `erased` must be a
    /// `Box<dyn Any + Send + Sync>` wrapping an `Arc<TraitObj>`; `get_dyn`
    /// reverses exactly that shape. Keyed by the trait object's `TypeId`.
    fn insert_dyn_erased(&mut self, type_id: TypeId, erased: Box<dyn Any + Send + Sync>) {
        self.dyn_map.insert(type_id, erased);
    }

    /// Typed singleton lookup by concrete type.
    pub fn get<T: Any + Send + Sync>(&self) -> Option<Arc<T>> {
        self.map
            .get(&TypeId::of::<T>())
            .and_then(|arc| arc.clone().downcast::<T>().ok())
    }

    /// Trait-object singleton lookup (ADR-0019). `T` is normally
    /// `dyn Trait + Send + Sync`; the stored box is a `Box<Arc<T>>` erased to
    /// `Box<dyn Any + Send + Sync>`, so we downcast back to `Arc<T>` and clone.
    pub fn get_dyn<T: 'static + Send + Sync + ?Sized>(&self) -> Option<Arc<T>> {
        self.dyn_map
            .get(&TypeId::of::<T>())?
            .downcast_ref::<Arc<T>>()
            .cloned()
    }
}

/// The constructed, validated application context (runtime half of the DI
/// model; the compile-time half is codegen + rustc, ADR-0001/0014).
pub struct AppContext {
    store: Store,
    /// Lifecycle-managed components in topological order (deps first), with the
    /// type name kept for diagnostics. `start` runs forward, `stop` in reverse
    /// (HLD-02 §5).
    lifecycle: Vec<(&'static str, Arc<dyn Lifecycle>)>,
    /// The merged configuration snapshot this context was built from
    /// (actuator `/env` reads this; components got their values at build).
    config: Config,
}

/// A trait-object singleton supplied at builder time (ADR-0019).
///
/// `erased` is a `Box<dyn Any + Send + Sync>` wrapping `Arc<TraitObj>`; the key
/// is the trait object's `TypeId`. Private — users interact via
/// [`ContextBuilder::register_dyn`].
struct DynRegistration {
    type_id: TypeId,
    type_name: &'static str,
    erased: Box<dyn Any + Send + Sync>,
    /// See [`ConcreteRegistration::overrides`].
    overrides: bool,
}

/// A concrete singleton supplied at builder time (the generic companion to
/// [`DynRegistration`]).
///
/// Like trait-object registrations these are pre-built graph leaves — they
/// satisfy constructor and `Inject<T>` edges without being `#[component]`
/// types — for values only constructable at runtime (a database connection
/// pool is the canonical case). Keyed by the concrete type's `TypeId`, the
/// same identity as `Store::insert`. This is a pure DI primitive with no
/// HTTP/data knowledge, consistent with ADR-0008's runtime singleton store.
struct ConcreteRegistration {
    type_id: TypeId,
    type_name: &'static str,
    instance: Arc<dyn Any + Send + Sync>,
    /// Exemption from graph exclusion: the instance came from
    /// [`ContextBuilder::replace`], so it *is* the exclusion's answer and must
    /// survive the filter (increment-12 plan D1).
    overrides: bool,
}

/// One graph-exclusion entry (increment-12 plan D1).
///
/// The name is a plain `&'static str` rather than a `Dependency`'s fn pointer
/// because a slicing harness discovers ids at runtime (from descriptor
/// metadata), where a non-capturing `fn() -> &'static str` cannot be built.
/// `exclude`/`exclude_type` fill it in from the compile-time type.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Exclusion {
    type_id: TypeId,
    type_name: &'static str,
}

/// Builder for [`AppContext`] — the config-override entry point today;
/// autoconfigure-module registration hooks in here later (LLD-02 §2.1).
#[derive(Default)]
pub struct ContextBuilder {
    config: Option<Config>,
    concrete_regs: Vec<ConcreteRegistration>,
    dyn_regs: Vec<DynRegistration>,
    /// TypeIds removed from the final graph whatever supplied them
    /// (`exclude`/`replace`, increment-12 plan D1). Test/advanced seam.
    excludes: Vec<Exclusion>,
}

impl ContextBuilder {
    /// Use an explicit [`Config`] instead of loading process defaults
    /// (`Config::load()`). This is the seam tests and `#[rust_boot_framework::main]`
    /// custom bootstrap use.
    pub fn config(mut self, config: Config) -> Self {
        self.config = Some(config);
        self
    }

    /// Register a trait-object singleton (ADR-0019).
    ///
    /// `T` is typically `dyn SomeTrait + Send + Sync`. The instance is keyed by
    /// the trait object's `TypeId` and satisfies any `Arc<dyn SomeTrait + Send +
    /// Sync>` constructor dependency — the escape hatch for `mockall`-style
    /// substitution and trait-based decoupling. This is **builder-time**
    /// registration, not a runtime registry (ADR-0001/0003): the graph is still
    /// validated at startup, and a duplicate trait object is a
    /// [`ContextError::Duplicate`].
    pub fn register_dyn<T>(mut self, instance: Arc<T>) -> Self
    where
        T: 'static + Send + Sync + ?Sized,
    {
        self.add_dyn(instance);
        self
    }

    /// Register a pre-built **concrete** singleton (the companion to
    /// [`register_dyn`](Self::register_dyn)).
    ///
    /// For instances only constructable at runtime — the canonical case a
    /// database connection pool created during bootstrap. It enters the store
    /// as a graph leaf and satisfies `Inject<T>`/constructor edges exactly
    /// like a `#[component]` does; a duplicate (registered twice, or colliding
    /// with a `#[component]`/`#[config]` type) is a [`ContextError::Duplicate`].
    pub fn register<T: Any + Send + Sync>(mut self, instance: Arc<T>) -> Self {
        self.add(instance);
        self
    }

    /// In-place variant of [`register`](Self::register) — the entry point
    /// autoconfigure modules use (they receive `&mut ContextBuilder`);
    /// app code normally wants the fluent consuming form.
    pub fn add<T: Any + Send + Sync>(&mut self, instance: Arc<T>) {
        self.concrete_regs.push(ConcreteRegistration {
            type_id: TypeId::of::<T>(),
            type_name: std::any::type_name::<T>(),
            instance,
            overrides: false,
        });
    }

    /// In-place variant of [`register_dyn`](Self::register_dyn) — the
    /// autoconfigure-module counterpart of [`add`](Self::add).
    pub fn add_dyn<T>(&mut self, instance: Arc<T>)
    where
        T: 'static + Send + Sync + ?Sized,
    {
        self.dyn_regs.push(DynRegistration {
            type_id: TypeId::of::<T>(),
            type_name: std::any::type_name::<T>(),
            erased: Box::new(instance),
            overrides: false,
        });
    }

    /// Remove `T` from the graph, whoever supplies it: a `#[component]` or
    /// `#[config]` descriptor, a builder registration, or an autoconfigure
    /// module's default (increment-12 plan D1). `T`'s constructor never runs,
    /// so its own dependencies stop being required — but a **remaining**
    /// component that injects `T` fails with the usual
    /// [`ContextError::Missing`] naming the dependent, which is the point: a
    /// slice that forgot a collaborator says so at startup rather than
    /// silently serving a hole.
    ///
    /// Excluding a type that appears nowhere is
    /// [`ContextError::UnknownExclusion`] (a typo'd slice must not pass tests
    /// that prove nothing), unless [`replace`](Self::replace) supplies it.
    ///
    /// This is a **test/advanced seam** (`rust-boot-test`'s slicing engine).
    /// Production graphs stay exactly as validated as before: every edge of
    /// every *surviving* component is still checked, there is no runtime
    /// re-resolution, and the actuator `/components` view reflects the pruned
    /// graph honestly.
    pub fn exclude<T: 'static>(self) -> Self {
        self.exclude_type(Dependency::of::<T>())
    }

    /// Dynamic form of [`exclude`](Self::exclude) from a `Dependency`
    /// condition entry (the shape descriptors and autoconfigure conditions
    /// already use).
    pub fn exclude_type(self, dep: Dependency) -> Self {
        self.exclude_id((dep.type_id)(), (dep.type_name)())
    }

    /// Runtime-discovered form: a slicing harness reads the ids off
    /// [`crate::component_descriptors`] and names them
    /// from the descriptor's `type_name`, so no compile-time type is available
    /// here.
    pub fn exclude_id(mut self, type_id: TypeId, type_name: &'static str) -> Self {
        if !self.excludes.iter().any(|e| e.type_id == type_id) {
            self.excludes.push(Exclusion { type_id, type_name });
        }
        self
    }

    /// The `@MockBean` analogue: drop every other supply of `T` (descriptor,
    /// builder leaf, autoconfigured default) and use `instance` instead.
    ///
    /// Unlike a plain [`register`](Self::register) this never collides —
    /// ordering cannot matter, "the graph has exactly my instance for `T`" is
    /// the guarantee (a `replace` after a module added a default still wins,
    /// and a second `replace` of the same type is last-writer-wins).
    pub fn replace<T: Any + Send + Sync>(mut self, instance: Arc<T>) -> Self {
        self.concrete_regs
            .retain(|r| !(r.overrides && r.type_id == TypeId::of::<T>()));
        self.excludes.push(Exclusion {
            type_id: TypeId::of::<T>(),
            type_name: std::any::type_name::<T>(),
        });
        self.concrete_regs.push(ConcreteRegistration {
            type_id: TypeId::of::<T>(),
            type_name: std::any::type_name::<T>(),
            instance,
            overrides: true,
        });
        self
    }

    /// Trait-object form of [`replace`](Self::replace) (`T` is usually
    /// `dyn SomeTrait + Send + Sync`) — the mock seam for ADR-0019 edges.
    pub fn replace_dyn<T>(mut self, instance: Arc<T>) -> Self
    where
        T: 'static + Send + Sync + ?Sized,
    {
        self.dyn_regs
            .retain(|r| !(r.overrides && r.type_id == TypeId::of::<T>()));
        self.excludes.push(Exclusion {
            type_id: TypeId::of::<T>(),
            type_name: std::any::type_name::<T>(),
        });
        self.dyn_regs.push(DynRegistration {
            type_id: TypeId::of::<T>(),
            type_name: std::any::type_name::<T>(),
            erased: Box::new(instance),
            overrides: true,
        });
        self
    }

    /// TypeIds already supplied at builder time (concrete + trait-object
    /// leaves). Framework-internal: autoconfigure condition evaluation
    /// (LLD-02 §2.2); app code never needs it.
    #[must_use]
    pub fn known_types(&self) -> Vec<TypeId> {
        self.concrete_regs
            .iter()
            .map(|r| r.type_id)
            .chain(self.dyn_regs.iter().map(|r| r.type_id))
            .collect()
    }

    /// Load config (if not given), evaluate autoconfigure modules
    /// (LLD-02 §2.2), apply exclusions, then validate and construct the
    /// component graph (ADR-0014).
    pub fn build(mut self) -> Result<AppContext, ContextError> {
        let config = match self.config.take() {
            Some(c) => c,
            None => Config::load().map_err(|e| ContextError::config(&e.to_string()))?,
        };
        crate::autoconfigure::evaluate(&mut self, &config)?;
        AppContext::assemble(config, self.concrete_regs, self.dyn_regs, self.excludes)
    }
}

impl AppContext {
    /// Validate and construct the whole component graph with process-default
    /// configuration (`Config::load()`).
    ///
    /// This is ADR-0014's mandatory startup tier: duplicate types, missing
    /// dependencies, and cycles are detected over the *complete* linkme slice
    /// (all crates), deterministically (type-name-sorted DFS), **before** any
    /// component is constructed — so a broken graph can never reach a
    /// partially-initialized state.
    ///
    /// Construction then runs in topological order (deps first, ties by type
    /// name).
    pub fn build() -> Result<Self, ContextError> {
        Self::builder().build()
    }

    /// The builder entry point (explicit config today; autoconfigure module
    /// registration later, LLD-02 §2.1).
    pub fn builder() -> ContextBuilder {
        ContextBuilder::default()
    }

    /// The merged configuration snapshot this context was built from.
    pub fn config(&self) -> &Config {
        &self.config
    }

    fn assemble(
        config: Config,
        concrete_regs: Vec<ConcreteRegistration>,
        dyn_regs: Vec<DynRegistration>,
        excludes: Vec<Exclusion>,
    ) -> Result<Self, ContextError> {
        let mut store = Store::new();
        let mut cfg_descs = config_component_descriptors();
        let mut descs = component_descriptors();

        // -1. graph exclusion (`ContextBuilder::exclude`/`replace`, plan D1):
        //     drop every non-override source of an excluded TypeId — descriptor
        //     components and config structs included, since the exclusion means
        //     "this graph does not have T", not "T's registration is late".
        //     Override leaves (from `replace`) are exempt: they are the
        //     exclusion's answer. Autoconfigure modules have already run
        //     against the pre-exclusion known set (documented), so a defaulted
        //     component an app excluded here is removed all the same.
        if !excludes.is_empty() {
            let is_excluded = |id: &TypeId| excludes.iter().any(|e| e.type_id == *id);
            let supplied = |id: TypeId| {
                concrete_regs.iter().any(|r| r.overrides && r.type_id == id)
                    || dyn_regs.iter().any(|r| r.overrides && r.type_id == id)
            };
            for e in &excludes {
                let id = e.type_id;
                let known = supplied(id)
                    || descs.iter().any(|d| (d.type_id)() == id)
                    || cfg_descs.iter().any(|d| (d.type_id)() == id)
                    || concrete_regs.iter().any(|r| r.type_id == id)
                    || dyn_regs.iter().any(|r| r.type_id == id);
                if !known {
                    return Err(ContextError::excluded(e.type_name));
                }
            }
            descs.retain(|d| !is_excluded(&((d.type_id)())));
            cfg_descs.retain(|d| !is_excluded(&((d.type_id)())));
        }
        let concrete_regs: Vec<ConcreteRegistration> = concrete_regs
            .into_iter()
            .filter(|r| {
                !excludes
                    .iter()
                    .any(|e| e.type_id == r.type_id && !r.overrides)
            })
            .collect();
        let dyn_regs: Vec<DynRegistration> = dyn_regs
            .into_iter()
            .filter(|r| {
                !excludes
                    .iter()
                    .any(|e| e.type_id == r.type_id && !r.overrides)
            })
            .collect();

        // 0. config components first — they are graph leaves (no deps of their
        //    own); regular components inject them as `Arc<CfgStruct>`.
        for i in 0..cfg_descs.len() {
            for j in (i + 1)..cfg_descs.len() {
                if (cfg_descs[i].type_id)() == (cfg_descs[j].type_id)() {
                    return Err(ContextError::duplicate(cfg_descs[j].type_name));
                }
            }
        }
        for d in &cfg_descs {
            let instance = (d.make)(&config)
                .map_err(|e| ContextError::config(&format!("{}: {e}", d.type_name)))?;
            store.insert(instance);
        }

        // 0.4 concrete builder registrations (the generic companion to the
        //     ADR-0019 dyn seam): validate, then insert as pre-built leaves so
        //     a runtime-created singleton (e.g. a connection pool) satisfies
        //     both `Inject<T>` and constructor edges — keyed by the concrete
        //     type's TypeId, exactly like descriptor-built components. A
        //     duplicate (same concrete type twice, or colliding with a
        //     `#[component]`/`#[config]` type) is a startup error.
        for i in 0..concrete_regs.len() {
            for j in (i + 1)..concrete_regs.len() {
                if concrete_regs[i].type_id == concrete_regs[j].type_id {
                    return Err(ContextError::duplicate(concrete_regs[j].type_name));
                }
            }
            if cfg_descs
                .iter()
                .any(|c| (c.type_id)() == concrete_regs[i].type_id)
                || descs
                    .iter()
                    .any(|d| (d.type_id)() == concrete_regs[i].type_id)
            {
                return Err(ContextError::duplicate(concrete_regs[i].type_name));
            }
        }
        let concrete_ids: Vec<TypeId> = concrete_regs.iter().map(|r| r.type_id).collect();
        for reg in concrete_regs {
            store.insert(reg.instance);
        }

        // 0.5 trait-object registrations (ADR-0019): validate, then insert as
        //     pre-built leaves before any component is constructed. A trait
        //     object collides only with itself or a same-TypeId leaf (never with
        //     a concrete component, whose TypeId differs).
        for i in 0..dyn_regs.len() {
            for j in (i + 1)..dyn_regs.len() {
                if dyn_regs[i].type_id == dyn_regs[j].type_id {
                    return Err(ContextError::duplicate(dyn_regs[j].type_name));
                }
            }
            if cfg_descs
                .iter()
                .any(|c| (c.type_id)() == dyn_regs[i].type_id)
                || concrete_ids.contains(&dyn_regs[i].type_id)
                || descs.iter().any(|d| (d.type_id)() == dyn_regs[i].type_id)
            {
                return Err(ContextError::duplicate(dyn_regs[i].type_name));
            }
        }
        let dyn_ids: Vec<TypeId> = dyn_regs.iter().map(|r| r.type_id).collect();
        for reg in dyn_regs {
            store.insert_dyn_erased(reg.type_id, reg.erased);
        }

        // 1. duplicates among regular components: the same fully-qualified type
        //    registered twice is an error.
        for i in 0..descs.len() {
            for j in (i + 1)..descs.len() {
                if descs[i].type_name == descs[j].type_name {
                    return Err(ContextError::duplicate(descs[j].type_name));
                }
            }
        }

        // A config struct and a regular component occupy the same singleton
        // slot, so they may not share a TypeId.
        for c in &cfg_descs {
            for d in &descs {
                if (c.type_id)() == (d.type_id)() {
                    return Err(ContextError::duplicate(d.type_name));
                }
            }
        }

        // 2. resolve dependencies by TypeId (ADR-0008): config, concrete
        //    builder registrations, and trait-object registrations are
        //    pre-built leaves; the rest are graph edges.
        let mut adj: Vec<Vec<usize>> = vec![Vec::new(); descs.len()];
        for (i, d) in descs.iter().enumerate() {
            for dep in d.deps {
                let dep_tid = (dep.type_id)();

                // pre-built leaves satisfy the edge
                if cfg_descs.iter().any(|c| (c.type_id)() == dep_tid)
                    || concrete_ids.contains(&dep_tid)
                    || dyn_ids.contains(&dep_tid)
                {
                    continue;
                }

                match descs.iter().position(|cand| (cand.type_id)() == dep_tid) {
                    Some(j) => adj[i].push(j),
                    None => {
                        return Err(ContextError::missing(d.type_name, (dep.type_name)()));
                    }
                }
            }
        }

        // 3. cycles + deterministic topological order
        let order = topo_order(&descs, &adj)?;

        // 4. construct in topological order
        let mut lifecycle: Vec<(&'static str, Arc<dyn Lifecycle>)> = Vec::new();
        for idx in order {
            let d = descs[idx];
            let instance = (d.make)(&store)?;
            if let Some(upcast) = d.as_lifecycle {
                if let Some(hooks) = upcast(&instance) {
                    lifecycle.push((d.type_name, hooks));
                }
            }
            store.insert(instance);
        }
        Ok(Self {
            store,
            lifecycle,
            config,
        })
    }

    /// Typed singleton lookup by concrete type (framework-internal, ADR-0008).
    pub fn get<T: Any + Send + Sync>(&self) -> Option<Arc<T>> {
        self.store.get::<T>()
    }

    /// Trait-object singleton lookup (ADR-0019). `T` is normally
    /// `dyn Trait + Send + Sync`; resolves instances registered via
    /// [`ContextBuilder::register_dyn`] and injected through
    /// `Arc<dyn Trait + Send + Sync>` constructor parameters.
    pub fn get_dyn<T: 'static + Send + Sync + ?Sized>(&self) -> Option<Arc<T>> {
        self.store.get_dyn::<T>()
    }

    /// Read-only access to the store (for framework crates: web DI hydration,
    /// actuator). Not part of the user-facing API.
    pub fn store(&self) -> &Store {
        &self.store
    }

    /// Run `Lifecycle::start` hooks in dependency order (deps first).
    ///
    /// On failure, already-started components are stopped in reverse order
    /// before the error is returned — startup never leaves a half-started app.
    pub async fn start(&self) -> Result<(), ContextError> {
        for (i, (name, hooks)) in self.lifecycle.iter().enumerate() {
            if let Err(e) = hooks.start().await {
                for (rolled_back, hooks) in self.lifecycle[..i].iter().rev() {
                    if let Err(e) = hooks.stop().await {
                        tracing::error!("`{rolled_back}` failed to stop during rollback: {e}");
                    }
                }
                return Err(ContextError::start_failed(name, &e.to_string()));
            }
        }
        Ok(())
    }

    /// Run `Lifecycle::stop` hooks in reverse dependency order.
    ///
    /// Every hook gets a chance to run even if earlier ones fail; the first
    /// failure is returned after the full shutdown pass.
    pub async fn stop(&self) -> Result<(), ContextError> {
        let mut first_error = None;
        for (name, hooks) in self.lifecycle.iter().rev() {
            if let Err(e) = hooks.stop().await {
                tracing::error!("`{name}` failed to stop: {e}");
                if first_error.is_none() {
                    first_error = Some(ContextError::stop_failed(name, &e.to_string()));
                }
            }
        }
        match first_error {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }
}

// Manual Debug impls: the store's values are erased (`Arc<dyn Any + …>`), so a
// derived Debug would not compile. Diagnostics print shape, not contents.

impl fmt::Debug for Store {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Store")
            .field("len", &self.map.len())
            .finish_non_exhaustive()
    }
}

impl fmt::Debug for AppContext {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AppContext")
            .field("store", &self.store)
            .finish()
    }
}

/// DFS over the dependency graph: detects cycles (reporting the path for
/// diagnostics) and yields a deterministic topological order (reverse
/// post-order).
fn topo_order(
    descs: &[&'static ComponentDescriptor],
    adj: &[Vec<usize>],
) -> Result<Vec<usize>, ContextError> {
    fn dfs(
        u: usize,
        descs: &[&'static ComponentDescriptor],
        adj: &[Vec<usize>],
        state: &mut [u8],
        stack: &mut Vec<usize>,
        order: &mut Vec<usize>,
    ) -> Result<(), ContextError> {
        match state[u] {
            BLACK => return Ok(()),
            GRAY => {
                let start = stack.iter().position(|&x| x == u).unwrap_or(0);
                let path: Vec<&str> = stack[start..]
                    .iter()
                    .map(|&idx| descs[idx].type_name)
                    .chain(std::iter::once(descs[u].type_name))
                    .collect();
                return Err(ContextError::cycle(path));
            }
            _ => {}
        }
        state[u] = GRAY;
        stack.push(u);

        let mut deps = adj[u].clone();
        deps.sort();
        deps.dedup();
        for v in deps {
            dfs(v, descs, adj, state, stack, order)?;
        }

        stack.pop();
        state[u] = BLACK;
        order.push(u); // post-order → deps always precede dependents
        Ok(())
    }

    let n = descs.len();
    let mut state = vec![WHITE; n];
    let mut stack = Vec::new();
    let mut order = Vec::new();
    // descs are already type-name-sorted → deterministic overall
    for i in 0..n {
        dfs(i, descs, adj, &mut state, &mut stack, &mut order)?;
    }
    Ok(order)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Foo;
    struct Bar;

    /// Regression guard for the store keying trap: `insert` must key by the
    /// CONCRETE inner type's TypeId, not the `Arc<dyn Any…>` wrapper's — and
    /// not by coercing `&Arc` to `&dyn Any` (which wraps the Arc itself).
    #[test]
    fn store_keys_by_concrete_type() {
        let mut store = Store::new();
        store.insert(Arc::new(Foo));
        store.insert(Arc::new(Bar));

        assert!(store.get::<Foo>().is_some(), "concrete-type lookup failed");
        assert!(store.get::<Bar>().is_some());
        // a type that was never inserted is absent
        struct Missing;
        assert!(store.get::<Missing>().is_none());
    }

    /// Regression guard for the ADR-0019 trait-object seam: a trait object is
    /// keyed by its own `TypeId` (disjoint from the concrete impl's), and
    /// round-trips through the `dyn_map` erasure.
    #[test]
    fn store_roundtrips_trait_objects() {
        trait Marker: Send + Sync {
            fn id(&self) -> u32;
        }
        struct Impl;
        impl Marker for Impl {
            fn id(&self) -> u32 {
                7
            }
        }

        let mut store = Store::new();
        let arc: Arc<dyn Marker + Send + Sync> = Arc::new(Impl);
        store.insert_dyn_erased(
            TypeId::of::<dyn Marker + Send + Sync>(),
            Box::new(arc) as Box<dyn Any + Send + Sync>,
        );

        // concrete lookup misses (different TypeId)
        assert!(store.get::<Impl>().is_none());
        // trait-object lookup round-trips
        let m = store
            .get_dyn::<dyn Marker + Send + Sync>()
            .expect("trait object present");
        assert_eq!(m.id(), 7);
    }

    /// Builder-time concrete registration (the pre-built-leaf seam a runtime
    /// pool uses): the instance is keyed by its concrete TypeId, returned by
    /// `get::<T>()`, and a duplicate type is a startup error — not a silent
    /// overwrite.
    #[test]
    fn builder_register_is_a_concrete_leaf() {
        #[derive(PartialEq, Debug)]
        struct Pool(u32);

        let ctx = AppContext::builder()
            .register(Arc::new(Pool(7)))
            .build()
            .expect("concrete leaf builds");
        assert_eq!(*ctx.get::<Pool>().expect("present"), Pool(7));

        let dup = AppContext::builder()
            .register(Arc::new(Pool(1)))
            .register(Arc::new(Pool(2)))
            .build();
        assert!(
            matches!(dup, Err(ContextError::Duplicate { .. })),
            "duplicate concrete register must be rejected"
        );
    }
}
