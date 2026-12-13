# Increment 11 Plan — Autoconfigure (LLD-02 §2)

**Sources:** `docs/lld/02-rust-boot-autoconfigure.md`, ADR-0001/0003/0007/0008
(esp. the TypeId-only amendment), ADR-0012/0014, HLD-02 §3–4.
**Scope decisions (agreed 2026-11-28):**
- **Mechanics + real wiring**: descriptor machinery, mutual-exclusion,
  `ContextConfig` binding, web propagator from config, `BootHttpClient`
  default module, web-demo switched to the auto-configured client.
- **Config overrides defaults** in web: `build_root_router` reads
  `ctx.get::<ContextConfig>()` when present, else today's defaults.
- No empty placeholder starter modules; `#[auto_configure]` proc-macro
  stays deferred (manual const statics, consistent with health); no
  auto-`init()` of observability (library-set global subscriber = smell).

## Reconciliations from LLD-02 (recorded, then implemented)

- **R1 — string conditions → TypeId conditions.** LLD §2.1's
  `provides/requires/backs_off_if_present: &[&str]` predates the TypeId-only
  revision (ADR-0008 amendment). Shipped shape: arrays of
  `Dependency { type_id: fn() -> TypeId, type_name: fn() -> &str }` (already
  const, already used by `ComponentDescriptor`), strings are diagnostics
  only. A name-keyed condition set would reintroduce the cross-crate
  aliasing fragility the revision removed.
- **R2 — `register` receives the loaded Config.** §2.1's
  `fn(&mut ContextBuilder)` cannot read any config (it loads inside
  `build()`). Shipped: `fn(&mut ContextBuilder, &Config) -> Result<(),
  ContextError>`; evaluation runs in `ContextBuilder::build` after config
  load, before `assemble`.
- **R3 — builder mutation API.** `ContextBuilder` methods are consuming;
  modules need `&mut`. Adds `ContextBuilder::add<T>(&mut self, Arc<T>)`
  (in-place concrete-leaf add; the fluent `register` delegates to it) and
  `ContextBuilder::known_types()` (framework-internal TypeId view for
  condition sets).
- **R4 — no `FeatureSet` re-check.** §2.2 step 1 referenced a `FeatureSet`
  type that doesn't exist and duplicates `#[cfg]` (the features field
  remains on the descriptor as diagnostics; `#[cfg]` is the mechanism —
  ADR-0001).
- **R5 — datasource autoconfig stays out.** `build()` is sync; pool
  creation is async. Pool/pool-like provisioning stays
  `ContextBuilder::register` in `main()` (6a design). Autoconfigure
  registers **sync-constructible** defaults only. Documented split, not a
  TODO.
- **R6 — evaluation = before validation, inside the same pass.** Modules
  run in `(order, name)` sort; back-off checked against {builder concretes,
  builder dyn leaves, COMPONENTS descriptors, CONFIG descriptors, prior
  modules' provides}; unmet `requires` → `ContextError::Missing` (module
  name + dep type name); everything a module adds then flows through the
  existing duplicate/cycle validation (no second path).
- **R7 — `context:` config shape.** Binds one struct:
  `ContextConfig { #[serde(default)] propagation: PropagationPolicy }`
  (`#[config(prefix = "context")]`, core). ADR-0012's
  `context.correlation.*` maps to `context.propagation.correlation.*`
  (the shipped policy tree nests correlation under propagation); the
  divergence is recorded in LLD-08 §2/ADR-0012 docs-sync rather than
  forking a second config surface.

## Starter content shipped (the "real wiring")

1. **`http_client` module** (`rust-boot-autoconfigure`, `http-client`
   feature): default `BootHttpClient` — policy from `context.propagation`,
   timeouts from `http-client.*` (`HttpConfig` #[config] in the module),
   `order = 200`, `backs_off_if_present = [BootHttpClient]`,
   `provides = [BootHttpClient]`. Apps that hand-build (different policy,
   token exchanger) register their own leaf and the module skips — the
   `@ConditionalOnMissingBean` analogue with teeth.
2. **web propagator**: `build_root_router` uses
   `ContextConfig.propagation` when the component exists (it always
   will for config-bearing apps; absent section ⇒ serde defaults ⇒
   same effective behavior as today's `DefaultPropagator::new()`).
3. **mutual exclusion**: `compile_error!` ×3 in autoconfigure behind
   matching features; umbrella `http-client/web/data-*/actuator` features
   now also enable their autoconfigure counterparts; umbrella links
   `rust-boot-autoconfigure` (non-optional, featureless default = empty).
4. **web-demo**: delete the hand-built client + `.register(Arc::new(http))`;
   allow-list + timeout move to `context:`/`http-client:` config keys;
   umbrella features gain `http-client`. Live-verify `/propagate`
   still forwards bearer (from config) and auto-config path is real.

## Steps (each: code + tests + commit)

**Step 1 — core: ContextConfig + machinery**
- `context.rs` config struct (or config.rs placement — code call),
  `autoconfigure.rs` module (descriptor + slice + sort), `build()`
  evaluation, `add`/`known_types`, `ContextError::missing` reuse.
- Tests: ordering/determinism, back-off on builder type, back-off on
  descriptor type, requires-missing error, provides chaining,
  ContextConfig default binding; watch existing slice-shape tests.
- Commit: `feat(core): Increment 11 step 1 — autoconfigure machinery + context config binding`

**Step 2 — autoconfigure crate: http_client module + mutual exclusion**
- Cargo features passthrough (`http-client = ["dep:rust-boot-http-client"]`
  etc.), `#[cfg]` module, descriptor static (manual, `__private::linkme`),
  compile_error trio, module tests under `--features http-client`
  (config-driven policy present; manual registration backs off).
- Manual verification: umbrella built with two data features fails with the
  expected error (one-shot, recorded in plan).
- Commit: `feat(autoconfigure): Increment 11 step 2 — BootHttpClient default module + data-feature mutual exclusion`

**Step 3 — web wiring + umbrella**
- `build_root_router` reads ContextConfig; umbrella links autoconfigure +
  maps features. Web tests: echo=false via `context:` config actually
  suppresses the header.
- Commit: `feat(web,rust-boot): Increment 11 step 3 — config-driven propagator + umbrella starter wiring`

**Step 4 — web-demo switch + live verify**
- Remove manual client; add `context:`/`http-client:` toml; verify
  /propagate bearer allow-list from config; /actuator/components shows the
  auto-registered BootHttpClient path (well — builder leaves are NOT
  descriptors; documented — so instead verify Inject resolves + bearer
  rides).
- Commit: `feat(examples): Increment 11 step 4 — web-demo auto-configures its outbound client`

**Step 5 — docs sync**
- LLD-02 reconciliation header + R1–R7 in-place edits (§2.1 descriptor
  shape, §2.2 evaluation, §5 decisions log incl. deferred macro/datasource
  note, taxonomy table `beans`→`components` leftover fix).
- ADR-0012 config-path mapping note; LLD-08 §2 same pointer.
- progress-plan header/§2/checklist/§8; README (status 1–11, autoconfigure
  mention in the core invariant row or new row, risks note: auto-registered
  defaults back off).
- 6a-plan R4/8-plan references "Increment 10 (autoconfigure)" corrected
  to 11 where they meant autoconfigure.
- Commit: `docs: Increment 11 complete — LLD-02 reconciliation (TypeId conditions) + README/plan sync`

## Definition of done

- 170 + new tests green; clippy/fmt clean; tree clean after 5 commits.
- Umbrella built with `data-seaorm,data-sqlx` fails with the named
  `compile_error!` (manual verification recorded).
- web-demo: no hand-built client; policy/allow-list from config;
  `/propagate` live-green.
- A module can only affect the graph through the same validation everyone
  else passes (no second container).
- LLD-02 §5 open items: two resolved (AutoConfigureFn signature — with the
  &Config amendment; order-i32 — kept), macro/datasource explicitly
  deferred with reasons, `beans` label fixed.

## Risks

| Risk | Mitigation |
|---|---|
| New core #[config] shifts slice expectations in existing tests | Run full workspace in step 1; fix shape-assertions, keep behavior tests untouched |
| Back-off miss: module registers while app ALSO registers later via add/register order | known set includes builder registrations at evaluation time (build() order is fixed: builder vec exists before modules run) |
| autoconfigure⇄starter dep tangle (module builds types it doesn't own) | autoconfigure→http-client is optional feature dep; descriptor TypeIds resolve via the same crate — no cycles; web/core untouched |
| Demo silently keeps hand-built path "for clarity" | Step 4 deletes it; live proof must use the module path |

---

## Implementation notes (recorded during 11)

- **Checklist ordering was wrong; corrected:** "assembly-time evaluation
  AFTER graph validation" is impossible — a module's additions must be in
  the same validation pass, so evaluation runs BEFORE it (config load →
  evaluate → validate+construct). progress-plan 11 ✅ records this.
- **The hard discovery — cross-rlib slice linking.** The first module test
  failed (client absent) because `linkme` sections are only collected from
  object files the linker *loaded*, and an unreferenced rlib CGU can be
  skipped — `#[used]` (which linkme applies) prevents post-load discard,
  not archive non-extraction. Fix: an anchor fn in the registration CGU +
  a `#[used]` fn-pointer in the final **binary** crate (umbrella static is
  best-effort only — its own TU may likewise be unextracted). New LLD-02
  §2.4. This generalizes to ANY future starter module.
- **`build()` partial-move fix:** the fluent `register` → in-place `add`
  refactor plus config `take()`, so `build(mut self)` can run modules before
  handing the vecs to `assemble`.
- **reqwest applies client defaults (user-agent) at SEND time**, not
  `Request::build()` — the first test iteration asserted UA on a built
  request and failed; moved to the e2e round-trip (which also asserts
  ambient correlation through the auto-configured client).
- **Feature-unification side effect:** after web-demo enabled
  `http-client`, `cargo test --workspace` began running the 3 previously
  feature-gated autoconfigure tests (175→179) — correct, noted so the
  count change isn't mysterious.
- **Umbrella `extern crate self` + hidden anchor static** in `rust-boot-framework`
  (`#[cfg(feature = "http-client")]`) — belt-and-suspenders; the reliable
  pin is the consuming binary's own `#[used]` static.
