# 0011. Handler DI: `Inject<T>` single-wrap, explicit marker, startup-time validation

- **Status:** accepted
- **Date:** 2026-11-21

## Context

Handlers receive components via axum extractors. The open question was how much
"sugar" the `#[controller]` macro should apply: expand `svc: OrderService` into a
single `Extension<Arc<OrderService>>`, or into nested multi-dependency injection — and
where the macro should stop and require explicit `State`/`Extension`.

Two constraints resolve the question:

1. **Constructor injection (ADR-0003) makes nested injection unnecessary.** Components
   are fully wired at context build; a handler only ever needs the top-level `Arc<T>`,
   never a raw dependency graph. So single-wrap is always sufficient.
2. **Bare-type inference is impossible.** The `#[controller]` macro expands before
   linking, but the component set is known only at link time (the `linkme` slice, ADR-0007).
   The macro cannot reliably distinguish "`OrderService` is a component" from "it is a
   custom extractor." Disambiguation must be syntactic, not type-based.

A further consequence: handler DI is *not* part of the compile-time DI graph (which
validates `#[component]`→`#[component]` edges only). HLD-03 §1.2's claim that a handler
needing an unregistered component "fails to build" is therefore too strong and is
corrected here to a startup-time check.

## Decision

**Handlers inject components via an explicit `Inject<T>` extractor (with optional
`#[inject]` sugar), expanding to a single `Extension<Arc<T>>`-backed lookup. No nested
injection, no bare-type inference. Controller DI references are validated at startup.**

Concretely:

1. `Inject<T>` is a rust-boot `FromRequestParts` extractor that reads `Arc<T>` from
   request extensions (hydrated by middleware from the `TypeId`-keyed store,
   ADR-0008, plus the ADR-0019 trait-object map for `Inject<dyn Trait>`).
2. The `#[controller]` macro passes standard axum extractors (`Path`, `Query`, `Json`,
   `Form`, `State`, `HeaderMap`, `Extension`, `CurrentUser`) through untouched. It only
   rewrites explicit DI markers: `Inject<T>` or `#[inject] T` → `Extension<Arc<T>>`.
   Bare types are never auto-wrapped.
3. The macro emits, alongside route tables, the list of injected component types per
   controller. At **context build (startup)**, rust-boot cross-checks these against the
   `linkme` component slice and fails fast with a named error if any is unregistered.
4. No nested multi-dependency injection: a handler receives the fully-wired component,
   never its transitive dependencies.

## Consequences

**Easier:**
- Single, predictable rule; no type-inference heuristics to debug.
- Clean DX via `Inject<T>` with an opt-in `#[inject]` shorthand.
- Early, loud failure for misconfigured controllers (startup), even though not
  compile-time.

**Harder / trade-offs:**
- Handler DI is validated at startup, not `cargo build` — a deliberate, documented
  downgrade from the earlier HLD wording (which was unachievable under ADR-0007/0008).
- `Inject<T>` exposes a thin runtime lookup; a 500 is still possible if startup
  validation is bypassed (e.g. a controller assembled manually outside the macro).

**Risks / follow-ups:**
- Update HLD-03 §1.2 to reflect startup-time (not compile-time) validation.
- Keep the `Inject<T>` lookup path thin: it must not become a general-purpose
  `ctx.get::<T>()` escape hatch (ADR-0008's internal-only rule).

## Related

- Depends on ADR-0007 (linkme), ADR-0008 (singleton store), ADR-0003 (constructor DI).
- Resolves open question #5 in `hld/03-web-data-cross-cutting.md`.
- Corrects HLD-03 §1.2's "fails to build" claim.
- Supersedes: none.

## Addendum — Increment 5 reconciliation (accepted, 2026-11-23)

This decision predates the TypeId-only refactor (`cb0bfa7`) and ADR-0019. The
handler-DI mechanism is unchanged in intent, but the concrete form shifted; the
`docs/lld/03-rust-boot-web.md` §0/§8 now encode the deltas. Key points:

1. **No string component names.** The original sketches used
   `ctx.get::<T>(type_name::<T>())` and `injected: &[&str]`. `AppContext::get`
   now takes no name arg (`registry.rs`), and the component store is keyed by
   `TypeId` alone (ADR-0008).
2. **Controller DI validation is TypeId presence, not string compare.** The
   `#[controller]` macro emits `Injection { display: fn() -> &'static str,
   present: fn(&AppContext) -> bool }` per injected edge; `validate_controllers`
   calls `(inj.present)(ctx)`. This removes the fragile `BTreeSet<&str>` match
   while keeping the same fail-fast guarantee (ADR-0011 §Decision.3).
3. **One extractor for concrete and trait objects.** `Inject<T: ?Sized>` serves
   both `Inject<OrderService>` and `Inject<dyn Repo + Send + Sync>`; hydration
   uses `ctx.get::<T>()` (concrete) or `ctx.get_dyn::<dyn Trait + Send + Sync>()`
   (ADR-0019). `Extensions` keys on `TypeId::of::<Arc<T>>()`, which is distinct
   for the concrete type and the trait object. The `dyn` seam ships in
   Increment 5 (per user scope decision).
4. **`with_context` is an async fn taking a `Future`,** not a closure-taking
   sync fn. Corrected in `docs/lld/03-rust-boot-web.md` §4.
5. **Increment 5 minimal scope.** Handler DI validation runs in
   `build_root_router` (validate-then-assemble); `AuthLayer` (increment 9) and
   OTel span instrumentation (increment 8) are deferred and `rust-boot-web` does
   not yet depend on security/observability.
6. **Macro path contract extended to web:** `#[controller]`-generated
   `linkme`/`axum` paths route through `::rust_boot_web::__private` (mirrors
   ADR-0007 for core), so app crates need only `rust-boot-framework` (`web` feature).

`Inject<T>` must remain thin (not a general `ctx.get` escape hatch) — unchanged.
