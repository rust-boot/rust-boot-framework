# 0019. Trait-object DI seam (`register_dyn`/`get_dyn`)

- **Status:** accepted
- **Date:** 2026-11-23

## Context

The TypeId-only DI system (`#[component]` + a `TypeId`-keyed store, ADR-0008)
understands **concrete** singletons only. A service that wants to depend on an
interface — and be testable by swapping a real repository for a fake/mock
(`MockOrderRepo`) — has no way to do so through the container: `#[component]`
rejects trait impls, and `Store::get::<T>` requires `T: Sized`, so
`Store::get::<dyn Trait + Send + Sync>()` does not even compile (`dyn` has no
known size, and `Arc<dyn Any>::downcast` also requires `Sized`).

The project's own analysis (`docs/analysis/03` §11, `docs/hld/03` §6) already
endorses **trait-object seams for mocking** as the immediate, zero-magic path
(`mockall` + traits), and ADR-0003 §3 explicitly reserves `dyn Trait` for where
"the developer explicitly opts into dynamic dispatch." This ADR implements that
reserved opt-in.

## Decision

**Add a builder-time trait-object registration seam.** Concrete components and
trait objects are stored in two *disjoint* maps keyed by `TypeId`; a trait
object's `TypeId` is distinct from its implementations', so the seam requires no
string qualifiers and preserves the TypeId-only model.

Concretely:

1. `Store` gains a second map `dyn_map: HashMap<TypeId, Box<dyn Any + Send + Sync>>`.
   The erased value is a `Box` wrapping `Arc<dyn Trait + Send + Sync>`; erasing
   the **container** (not the trait object) is what makes the seam compile —
   `Arc<dyn Trait>` cannot upcast-coerce to `Arc<dyn Any>` (`Any` is not a
   supertrait of `Trait`).
2. `Store::get_dyn<T: 'static + Send + Sync + ?Sized>(&self) -> Option<Arc<T>>`
   looks up by `TypeId::of::<T>()` and downcasts the box back to `Arc<T>`.
3. `ContextBuilder::register_dyn<T: 'static + Send + Sync + ?Sized>(instance: Arc<T>)`
   records the instance keyed by `TypeId::of::<T>()` + `type_name::<T>()` for
   diagnostics.
4. `AppContext::get_dyn::<T>()` exposes the same lookup for framework crates.
5. `AppContext::assemble(config, dyn_regs)` inserts trait objects as **pre-built
   leaves** (order: config → trait objects → components). A trait object
   collides only with another trait object of the same `TypeId` or a
   same-`TypeId` leaf — **never** with a concrete component, because
   `TypeId::of::<Concrete>() != TypeId::of::<dyn Trait + Send + Sync>()`
   (asserted by the `store_roundtrips_trait_objects` unit test).
6. `#[component]` now accepts `Arc<dyn Trait + Send + Sync>` constructor
   parameters: the macro detects `Type::TraitObject` and emits a `Store::get_dyn`
   lookup (concrete deps keep `Store::get`). Graph edges are still `TypeId`-based,
   so `Dependency` is unchanged.

## Consequences

**Easier:**
- Mocking: `mockall`-generated `impl Repo for MockRepo` is registered with
  `.register_dyn::<dyn Repo + Send + Sync>(Arc::new(MockRepo))`, and any
  `Arc<dyn Repo + Send + Sync>` dependency receives it.
- Dependency inversion without string keys: depend on the trait, not the concrete
  type; a real and a mock registration can even coexist with the concrete impl
  (distinct `TypeId`s).
- Startup validation still covers the seam: a missing trait object is a named
  `ContextError::Missing`, a duplicate is `ContextError::Duplicate`.

**Harder / trade-offs:**
- The store now has two maps; slightly more internal surface. Lookups remain
  `O(1)` and the maps are provably disjoint (no shared key).
- The trait must be **object-safe** (same constraint as `mockall`).
- Constructor bounds must be written explicitly: `Arc<dyn Trait + Send + Sync>`
  (the macro cannot silently add `+ Send + Sync` to your signature).

**Risks / follow-ups:**
- **Not a runtime registry.** `register_dyn` is *builder-time* only; there is no
  string-keyed or post-build mutation path (ADR-0001's "thin runtime" boundary).
- **No lifecycle hooks** for trait-object registrations — they are pre-built
  instances. If a trait object needs `start`/`stop`, wrap it in a concrete
  `#[component(lifecycle)]`.
- **Does not yet isolate tests.** `AppContext::build()` still eagerly constructs
  every `#[component]`; the seam substitutes collaborators but does not prune the
  graph. Subgraph/slice selection remains the `rust-boot-test` increment (HLD-03
  §6 tier b).
- **`Inject<dyn Trait>`** (web) is a follow-up: middleware must hydrate
  `Extension<Arc<dyn Trait>>` from `dyn_map` (ADR-0011).

## Related

- Depends on ADR-0003 (compile-time DI opt-in clause), ADR-0008 (TypeId store),
  ADR-0011 (handler DI), ADR-0014 (startup validation).
- Amends the "no same-type multiples / no qualifier" limitation recorded in
  ADR-0008 (amendment) and `README.md` by offering a type-safe alternative
  (depend on the trait, or register the trait object) instead of a string key.
- Implements the "trait-object seams for mocking" path from `docs/analysis/03`
  §11 and `docs/hld/03` §6.
- Supersedes: none.
