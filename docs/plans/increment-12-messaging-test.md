# Increment 12 Plan — Messaging dummy + test harness

**Sources:** HLD-03 §6 (test slicing table), HLD-04 §7 + ADR-0006 §6/§7
(messaging: carrier binding, "Authorization never"), LLD-08 §4, progress-plan §5.

**Scope decisions (agreed 2026-11-28):**
- **Slicing**: core gains the `exclude`/`replace` primitive; `rust-boot-test`
  implements controller-seeded graph pruning (HLD-03 §6 tier (b)) *without* a
  proc-macro. `#[web_slice]` sugar stays in the 6b macro pass.
- **Messaging**: carrier binding + envelope/handler traits + `LoopbackBus`
  (the plan's "dummy no-op implementation"). No Kafka, no autoconfigure module
  (auto-registering an in-memory dummy into production contradicts ADR-0001).
- **No data-slice helpers** in `rust-boot-test` (the `@DataJpaTest` row stays
  unshipped; in-memory sqlite setup duplication is reaped in 6b).

## Design decisions taken up front

- **D1 — exclusion is descriptor-first, override-exempt.** `exclude::<T>()`
  removes *every* source of `TypeId<T>` from the final graph: `#[component]`
  and `#[config]` descriptors, builder leaves (concrete + dyn), and
  autoconfigure-module additions (modules still evaluate against the
  pre-exclusion known set — they may register a default, which is then
  dropped; documented, not a bug). `replace::<T>(x)` = exclude + insert an
  **override** leaf exempt from filtering, last-writer-wins. That makes the
  `@MockBean` semantics order-independent: "the graph has exactly my instance
  for T" regardless of who else wanted to supply one.
- **D2 — excluding a type that isn't in the graph is an error**
  (`ContextError::UnknownExclusion`), not a silent no-op: a typo'd slice
  otherwise passes tests that prove nothing. An override satisfies the check
  by definition.
- **D3 — exclusions are `Dependency`-typed** (TypeId + diagnostics name), the
  same identity shape as everything else since the ADR-0008 amendment. The
  dynamic form (`exclude_type(TypeId, fn() -> &'static str)`) is what the
  harness computes; the typed `exclude::<T>()` is what app code writes.
- **D4 — `Injection` must carry a TypeId** for controller-seeded reachability
  to exist at all (today it has only `display` + a `present` closure, so a
  slice could not name its seeds). The macro emits
  `type_id: || TypeId::of::<#ty>()` — valid for concrete *and*
  `dyn Trait + Send + Sync` paths, mirroring `display`'s pattern.
- **D5 — messaging's credential rule is structural, not policy.** Publish:
  `publish_headers` never receives a credential argument and core's
  `DefaultPropagator::inject` never writes Authorization. Consume: extraction runs
  through a private no-credential carrier view, because core's `extract` *does*
  read an inbound `authorization` header (correct for HTTP, wrong for a message
  that any producer can forge). A hostile header cannot mint a `SecurityContext`.
  **Amended during implementation:** the claim "the rule holds even against a
  misconfigured policy" was wrong on the publish side. The whitelist governs
  *attributes*, and `extract` copies an inbound header of a whitelisted name
  **into attributes** — so `context.propagation.headers = ["authorization"]` turns
  the caller's bearer into an ordinary propagating value, which on a fan-out topic
  means every consumer and every replay within retention holds it.
  `publish_headers` now strips the credential name regardless of config, with a
  test asserting precisely that config shape
  (`a_whitelisted_authorization_name_cannot_put_creds_on_a_message`). The strip
  lives in messaging, not core: core's whitelist means "this app-named attribute
  propagates" (ADR-0012) and HTTP has a host gate as its compensating control,
  while events have neither a peer to scope to nor a revocation path — so the
  credential rule belongs at the messaging edge.
- **D6 — deterministic config means no files.** `Config::builder()` merges
  `application.toml`/`application-{profile}.*` from `dir` (default cwd) — so
  today's 13 "isolated" test configs are only accidentally isolated (nothing
  in the repo has a stray `application.toml`). Adds `ConfigBuilder::no_files()`
  and the harness uses it: test determinism must be a guarantee, not luck.
- **D7 — the loopback bus delivers inline.** `publish().await` calls handlers
  synchronously in subscription order and returns per-handler results: a
  dummy transport must be deterministic (no tasks, no ordering surprises);
  a real broker's async delivery is a v2 concern with its own ADR.

## Steps (each: code + tests + commit)

**Step 1 — core/web primitives**
- `ContextBuilder::exclude::<T>()` / `exclude_type(..)` / `replace::<T>()` /
  `replace_dyn::<T: ?Sized>()`; `ConcreteRegistration.override` flag; assemble
  filtering + `ContextError::UnknownExclusion`; `ConfigBuilder::no_files()`.
- web: `Injection.type_id` (+ macro emission, + the one hand-written
  construction site in `router.rs`), `controller_descriptors()` accessor if the
  slice isn't already reachable through the crate root.
- Tests: descriptor/leaf/dyn exclusion, lifecycle not started when excluded,
  replace wins over a `#[component]`, replace-after-autoconfigure-module,
  unknown exclusion errors, live-dependent-of-excluded → named `Missing`,
  `no_files` isolation, `Injection.type_id` for concrete + dyn.
- Commit: `feat(core,web): Increment 12 step 1 — graph exclusion/override primitives + deterministic config isolation`

**Step 2 — rust-boot-messaging**
- `MessageHeaders` (owned, canonical-case keys, `ContextCarrier`, wire pairs),
  `MessageEnvelope` (topic/headers/bytes + JSON helpers with content-type),
  `MessageHandler` (`async_trait`, object-safe), `MessageError`.
- Glue: `publish_headers` / `publish_from_current` / `consume_context`
  (+ `NoCredential` carrier view), `LoopbackBus` (subscribe/publish/counts).
- Tests per D5 both directions + loopback round-trip (correlation, trace,
  whitelisted tenant ride; credentials never do, inbound or outbound),
  handler-error surfacing, no-current-context publish (headers stay legal).
- Commit: `feat(messaging): Increment 12 step 2 — ContextCarrier message binding + traits + loopback dummy`

**Step 3 — rust-boot-test**
- `test_config()` (isolated: no files/env/args) + `TestApp` builder
  (`.toml_str`, `.register`, `.register_dyn`, `.without::<T>`, `.replace::<T>`,
  `.stub_dyn`, `.build()`), controller-seeded `.web_slice()` reachability
  pruning (keeps: all `#[config]` descriptors, builder leaves, closure of
  controller injections), `TestServer`/`TestClient` behind the `web` feature
  (`get/post/put/delete`, `.header`, `.json`, `.bearer`, `.in_context`,
  response `.status/.header/.text/.json`), `pub use mockall` seam.
- Tests: slice prunes an unrelated heavy component (its constructor must not
  run), slice keeps a reachable collaborator, `replace` swaps a real component
  for a mockall mock, forgotten collaborator → `Missing` naming the controller,
  client asserts status/json/echo header, `in_context` reaches a handler.
- Commit: `feat(test): Increment 12 step 3 — test slicing, mock seams, in-process client`

**Step 4 — dogfood + umbrella**
- Convert `rust-boot-actuator/tests/endpoints.rs` oneshot ceremony + its
  hand-rolled config to `TestApp`/`TestClient` (dev-dep, no cycle: actuator ✗
  in test's deps), and web-demo's live-server test for `/hello` → in-process
  (dev-dep) — keeping at least one live-socket test for realism.
- Umbrella: `test`/`test-web` feature mapping, `messaging` already present;
  re-export `rust_boot_test as test`? (`test` is a reserved-ish module name in
  some contexts — code call, verify) and messaging re-export.
- Full workspace green, clippy/fmt, `cargo run -p web-demo` smoke.
- Commit: `test(examples,actuator): Increment 12 step 4 — dogfood the harness + umbrella wiring`

**Step 5 — docs sync**
- HLD-03 §6: tier (b) shipped (TypeId pruning, macro deferred), table rows
  updated (`@DataJpaTest` marked deferred with reason).
- HLD-04 §7 + LLD-08 §4 + ADR-0006 implementation note: messaging now ships
  the binding + dummy; "no Kafka impl in v1, gates on real transport + ADR"
  unchanged.
- LLD-01: exclude/replace + `no_files`; LLD-03 §7 note on `Injection.type_id`.
- LLD-06 mapping table: `@MockBean`/`@WebMvcTest`/`@SpringBootTest` rows.
- progress-plan (header, §5 checklist ✅ with corrections, §8 → 13 or 6b),
  README (status 1–12, Messaging/Test rows, stub list now only `data-diesel`).
- Commit: `docs: Increment 12 complete — messaging dummy + test harness reconciled across HLD/LLD/README`

## Definition of done

- Workspace tests: 179 + new, all green; clippy + fmt clean on touched crates.
- `@MockBean` equivalent is real: a `#[component]` replaced by a mock in a
  test, with the replaced component's own dependencies no longer required.
- A test cannot be affected by the developer's environment (`no_files` +
  no env + no args + explicit toml).
- Messaging: both credential directions provably closed by tests; no transport
  dependency added to the tree.
- `web-demo` still boots and serves live (smoke).

## Risks

| Risk | Mitigation |
|---|---|
| Exclusion becomes an escape hatch around startup validation in production code | Semantics documented as test/advanced; assemble still validates every *remaining* edge; actuator `/components` unchanged |
| `Injection.type_id` change breaks descriptor-shape assertions | Only one hand-written construction site (`router.rs` test) + macro; run full suite in step 1 |
| Reachability keeps too much (a component with no injectors is only pruned if nothing needs it) | That is the intent; tests assert constructor side-effect counts, not slice size |
| Harness needs the *crate's own* linkme slice, and test binaries that reference nothing lose entries (LLD-02 §2.4) | Harness docs + anchor pattern: integration tests reference the fixture module; unit tests inside the crate are always loaded |
| dev-dep cycle if web/actuator depend on the harness | Only actuator + examples converted (neither is a dep of rust-boot-test); `rust-boot-web`'s own tests keep hand-rolled oneshots (it is the harness's own dependency) |

---

## Implementation notes (recorded during 12)

- **Fixture discipline bit us exactly as predicted.** The first version of
  `core_harness.rs` declared an *unbuildable* component (dep on a type nothing
  registers) to make pruning observable. Since `linkme` slices are **per test
  binary**, that single descriptor made every other test in the file fail to
  build. Fix: such fixtures need their own file — which is *why* `web_slice.rs`
  owns the "slice excludes the impossible component" case and `core_harness.rs`
  uses only buildable fixtures (plus the deliberately-absent `AbsentThing`, which
  is never declared as a component at all).
- **`exclude` had to accept runtime-discovered ids.** The plan's D3 said
  "exclusions are `Dependency`-typed"; that holds for compile-time calls, but a
  slicing engine reads ids off descriptors, and `Dependency`'s
  `type_name: fn() -> &'static str` cannot be built from a runtime `&'static str`
  (a closure capturing it is not coercible to a fn pointer). Shipped: a private
  `Exclusion { type_id, type_name: &'static str }` record with three entry points
  — `exclude::<T>()`, `exclude_type(Dependency)`, `exclude_id(TypeId, name)`.
- **An ambient-context knob was built, tested, and deleted.** `TestRequest::
  in_context(Arc<RequestContext>)` looked like the obvious way to test outbound
  propagation. It is wrong: `ContextLayer` re-establishes the request context
  from headers, so the supplied scope is overwritten before any handler runs.
  The test discovered this by failing (ambient `test-99`, observed
  `incoming-1`). Replaced with `.correlation(id)` — which is what a real client
  does — and the reasoning is recorded at the site so nobody reintroduces the
  dead knob.
- **A pre-existing web gap fell out of the harness** (lld/03 §9): axum-native
  extractor rejections answer `400 text/plain` ("Invalid URL: Cannot parse `nope`
  to a `u64`") instead of `application/problem+json`. Deliberately *not* fixed
  here: the fix is a body-buffering layer at the edge (streaming/`content-length`
  consequences) — an increment-13 decision, not a test-increment side quest. The
  test asserts today's shape so the day it is fixed, a test fails informatively.
- **`nest("/")` is not allowed in axum 0.8** ("use merge instead"), which is why
  `TestServer` has both `nest(path, router)` and `merge(router)`; the actuator
  tests use `merge` to keep endpoint paths verbatim at the served root.
- **The two actuator tests that were secretly environment-dependent**:
  `AppContext::builder().build()` (no `.config(..)`) runs `Config::load()` —
  merging `application.toml` from the crate's cwd. They passed because no such
  file exists *here*. Now harness-built, so they assert what they think they
  assert.
- **`TracingPolicy`/`CorrelationPolicy` are single-field-ish**: struct-update
  `..Default::default()` on `TracingPolicy { enabled: false, .. }` is a clippy
  `needless_update` — small, but it says the policy tree is flatter than the ADR
  sketch implied.
- **Test count**: 179 → 229 (+11 core exclusion, +21 messaging, +17 harness,
  +umbrella/dev-dep feature unification brings the feature-gated harness tests
  into the workspace run).
