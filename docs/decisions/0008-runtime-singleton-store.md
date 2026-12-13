# 0008. Runtime singleton store: `TypeId`-keyed Arc map (internal only)

- **Status:** accepted (amended 2026-11-23 — qualifier dimension removed)
- **Date:** 2026-11-21

## Context

A DR-0001 keeps the runtime context "thin": compile time decides what code exists;
runtime only wires the already-validated component graph. After resolution, the
resolved singleton instances (`Arc<T>`) must be stored somewhere. The options:

- **Typed generated struct** (`struct AppContext { order_service: Arc<OrderService>, … }`) —
  zero-cost typed access, but **incompatible with ADR-0007**: the `#[rust_boot_framework::main]`
  macro expands before linking, so it cannot enumerate the components that `linkme`
  assembles at link time. Requires abandoning distributed registration.
- **Typed slots** (`OnceCell<Arc<T>>` per component + erased bootstrap handle) —
  typed and `linkme`-compatible, but high codegen/indirection cost for marginal gain.
- **Arc-keyed map** — uniform, enumerable, simplest.

The key realization: **the "missing bean = compile error" guarantee (ADR-0003) comes
from compile-time graph validation, not from how instances are stored.** The public DI
API is always typed (extractors + constructor injection); the store is internal. And
actuator introspection should read the `linkme` descriptor slice, not downcast instances.

## Decision

**Store resolved singletons in a `TypeId`-keyed map of `Arc<dyn Any + Send + Sync>`.
The store is internal-only and write-once; actuator introspection reads the descriptor
slice.**

Concretely:

1. `AppContext` holds `singletons: HashMap<TypeId, Arc<dyn Any + Send + Sync>>`.
   Each registered concrete type has exactly one singleton.
2. **Internal only** — user code never calls the store directly. Public DI is typed:
   handlers receive `Extension<Arc<T>>`, services get constructor injection.
3. **Write-once at context build, read-only after** — no post-startup mutation, so the
   store cannot regrow into a mutable runtime container (ADR-0001's explicit warning).
4. **Introspection via descriptors** — the actuator "beans" endpoint enumerates the
   `linkme` component descriptor slice (type name, type id, dependencies), never
   downcasts the instance map.

### Amendment (2026-11-23): qualifier dimension removed

The original decision keyed the store by `(TypeId, name)` to reserve a qualifier
dimension for Spring-style `@Qualifier` / multiple beans of the same type. That
dimension was **removed**: `TypeId` alone is the identity, and `#[component(name)]` /
`#[inject(name)]` are not part of the API. Consequences:

- Same-named structs in different modules coexist automatically (distinct `TypeId`s).
- Multiple instances of the *same* concrete type are **not representable**. Applications
  that need two beans of the same shape must register a newtype wrapper.
- `ComponentDescriptor` carries a diagnostics-only `type_name` (`module_path!()::Type`)
  and `Dependency` carries `type_id` + `type_name`; neither is a lookup key.

## Consequences

**Easier:**
- Simplest structure that works with `linkme`; no per-component `OnceCell` machinery.
- Uniform storage makes the context build trivial and actuator introspection cheap.
- No string identity to keep in sync across crates; `TypeId` is compiler-guaranteed.

**Harder / trade-offs:**
- The store erases type at rest (`dyn Any`); dynamic dispatch/downcast occurs on the
  *internal* path only. Public access is typed, so this is acceptable.
- Two invariants must be enforced by construction (not convention): write-once, and
  no user-visible access. A private field + a builder API enforces both.
- No qualifier seam: same-type multiples require newtype wrappers.

**Risks / follow-ups:**
- **Resolved by ADR-0019:** the `register_dyn`/`get_dyn` trait-object seam was
  added (its own ADR) rather than re-adding a string key. For two distinct
  singletons of the *same concrete* type, a newtype wrapper remains the option.
- Decide the downcast safety boundary: internal `get::<T>()` uses
  `downcast_ref::<T>()` and expects success post-validation; a panic here indicates a
  bug, not a user error.

## Related

- Depends on ADR-0007 (`linkme` distributed registration) and ADR-0003 (compile-time
  graph validation).
- Reaffirms ADR-0001's "thin runtime context" boundary.
- Resolves open question #2 in `hld/02-core-abstractions.md`.
- Supersedes: none (amended in place 2026-11-23).
