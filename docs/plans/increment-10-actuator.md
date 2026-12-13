# Increment 10 Plan — Actuator (LLD-05)

**Sources:** `docs/lld/05-rust-boot-actuator.md`, ADR-0007/0008 (descriptor
introspection), ADR-0013 (/env redaction), increment 8's `prometheus_scrape()`.
**Scope decisions (agreed):**
- **`/actuator/beans` → `/actuator/components`** (the codebase's own word;
  `beans` survives only as the Spring-analogue column in the mapping table).
- **Manual linkme registration** for health indicators (no new proc-macro).
- **App-provided `AppInfo`** for `/info` (no build.rs/git this round).

## Design

- **Health types live in `rust-boot-core`** (LLD §6 proposal accepted):
  `HealthStatus`, `ComponentHealth`, `Health`, `HealthIndicator` trait
  (`name()` + async `check()`), and `HealthIndicatorDescriptor` —
  const-constructible like every other slice entry (ADR-0007). The LLD's
  sketch had `build: fn() -> Arc<dyn HealthIndicator>` with a hand-wavy
  "resolved at build" comment — replaced: the descriptor holds
  `check: fn(&AppContext) -> BoxFuture<'_, ComponentHealth>`, so indicators
  read their dependencies from the built context (pools etc.) with no
  second DI path and no instance downcasting.
  - `HealthGroup { Liveness, Readiness, Both }` as a per-descriptor field;
    `/health?group=liveness|readiness` filters (default `all`).
    Overall status = worst-case (`Down` wins).
  - Registration: `#[linkme(crate = ::rust_boot_core::__private::linkme)]`
    static + `HealthIndicatorDescriptor::new(...)` (~5 lines, example in
    web-demo).
- **Actuator = standalone router, zero web dependency** (the scaffold deps
  confirm this was always the intent): `pub fn router(ctx: Arc<AppContext>)
  -> axum::Router<()>` with closures capturing the context; apps mount via
  `build_root_router(ctx)?.nest("/actuator", rust_boot_actuator::router(ctx))`.
  The LLD's "all endpoints are ordinary #[controller]s" line is reconciled
  away: `#[controller]` would force actuator→web deps AND auto-mount for
  every linker of the crate — a mounted router is opt-in per app, which is
  what "feature-gated endpoints" wants.
- **Endpoints:**
  | Route | Backed by | Notes |
  |---|---|---|
  | `GET /health` (+`?group=`) | `HEALTH_INDICATORS` slice (core) | JSON `Health`; empty slice ⇒ `UNKNOWN` + 200 |
  | `GET /info` | `ctx.get::<AppInfo>()` | `{}` when absent; `AppInfo(pub serde_json::Value)` lives in the actuator crate |
  | `GET /metrics` | `observability::prometheus_scrape()` | `text/plain; version=0.0.4`; **503** when no recorder installed (explicit, not an empty 200) |
  | `GET /env` | `ctx.config().extract::<serde_json::Value>()` | recursive redaction: key contains `password|secret|token|authorization|credential|key` (case-insensitive) ⇒ `"[REDACTED]"`; values never echoed for matched keys |
  | `GET /components` | `component_descriptors()` + `config_component_descriptors()` | `ComponentView { type_name, type_id, deps, lifecycle }` + `ConfigView { type_name, prefix }`; NO `name`/`features` fields — those died with TypeId-only DI (stale LLD sketch) |
- **Feature gating**: `cargo features = [ ... "actuator" ]`? No — the
  endpoint set is fixed at compile of this crate; the *mount* is the opt-in
  (apps that don't nest get nothing). Umbrella `actuator` feature already
  exists (`dep:rust-boot-actuator + observability`), matches.

## Steps (each: code + tests + commit)

**Step 1 — core health types + slice**
- `rust-boot-core/src/health.rs` (+ module wiring, re-exports, docs);
  unit tests: aggregation worst-of, serde shape (`UPPERCASE` status),
  group filtering logic (pure fn), descriptor const-construct.
- Commit: `feat(core): Increment 10 step 1 — Health model + HEALTH_INDICATORS slice`

**Step 2 — actuator crate**
- `router(ctx)`: five handlers as above; `redact()` recursive fn;
  `AppInfo` newtype.
- Tests (bind-ephemeral axum, the increment-7 harness): /health with two
  fake indicators (up + down ⇒ DOWN, details present, group filter),
  /info empty + present, /metrics 503 without recorder / text with
  (separate test binaries — recorder install-once), /env redaction cases
  (nested, array elements, case-insensitive key match, non-match intact),
  /components lists the process's real descriptors incl. lifecycle flag.
- Commit: `feat(actuator): Increment 10 step 2 — operational endpoints over descriptor slices`

**Step 3 — web-demo mount + live verify**
- Nest `rust_boot_actuator::router(Arc::clone(&ctx))` under `/actuator`;
  register `AppInfo`; add a real `DbHealth` indicator (`SELECT 1` via the
  sqlite pool, Readiness group).
- Live: /health UP, group filters, /components shows Greeter/orders
  descriptors + DataConfig, /env shows `[REDACTED]` for a fake
  `app.token`-style key (add one to the demo config toasts… rather
  `[secrets] api-token = "s3cr3t"`), /metrics shows `http_requests_total`
  after traffic.
- Commit: `feat(examples): Increment 10 step 3 — web-demo mounts the actuator, live-verified`

**Step 4 — docs sync**
- LLD-05 reconciliation header + body updates: `/components` naming (with
  rationale), descriptor `check: fn(&AppContext)` replacing the sketch's
  `build: fn() -> Arc`, "ordinary #[controller]s" → standalone mounted
  router, BeanView→ComponentView field set, §6 → decisions log (macro
  deferred, git metadata deferred, authn/z: **documented position —
  /actuator is unauthenticated by default, mounting it behind
  RequireAuth/CurrentUser is the app's call**; loggers stay out of v1).
- progress-plan (header, §2, checklist ✅, §8 → 11/6b), README (status 1–10,
  Actuator row, quick start curls), mapping table rows (Actuator endpoints
  full; `beans` row renamed note).
- Commit: `docs: Increment 10 complete — LLD-05 reconciliation (/components) + README/plan sync`

## Definition of done

- workspace green (148 + new), clippy clean libs, fmt clean, tree clean.
- `/actuator/components` (not `/beans`) is the shipped path, consistently in
  code, tests, docs, and the mapping table's Spring-analogue note.
- Health aggregation + group filter unit-proven; redaction key-set tested
  adversarially (nested + array + case); /metrics 503-when-absent proven.
- web-demo live: health flips honestly (indicator checks the real pool).
- LLD-05 §6 open items each closed with a one-line decision.

## Risks

| Risk | Mitigation |
|---|---|
| /env leaks a secret through an unexpected key name | deny-list by substring; a value is masked whenever ANY ancestor-or-self key matches; test matrix incl. `apiKey`, `aws-access-key-id` (kebab), nested `db.password` |
| health fn-pointer can't hold state | by design: state comes from `&AppContext` (components are singletons — exactly the thing a check inspects) |
| `nest("/actuator", …)` ordering vs ContextLayer | ContextLayer wraps the whole assembled router incl. the nest in the example — actuator requests get spans/ids too; verify live |
| metrics test poisons global recorder | recorder-dependent tests live in dedicated binaries (established discipline) |

---

## Implementation notes (recorded during 10)

- **`/beans → /components`** (user scope call, 2026-11-28): no alias route
  ships; the mapping table carries the Spring correspondence instead. LLD-05
  rewritten with the rename + its rationale.
- **LLD-05's sketch was stale in three spots**, each corrected in code and
  docs: `BeanView { name, features }` (those descriptor fields died with
  TypeId-only DI — view is `{type_name, type_id, deps, lifecycle}`);
  `build: fn() -> Arc` with unresolvable deps (shipped: `check(&AppContext)`);
  "endpoints are ordinary #[controller]s" (shipped: standalone mounted
  router — actuator has no web dependency, and the mount IS the gate).
- **Demo config keys `secrets.*` / `datasource.*` exist solely as redaction
  bait** for the live `/actuator/env` proof (including a credential-bearing
  URL under the benign key `url` — the case key-patterns alone would miss).
- **Found + fixed while verifying:** the increment-8 metric label rendered
  `status="200xx"` (format slip); now the `2xx` class convention
  (`rust-boot-web` step-3 commit).
- **`install_recorder()` made public** on observability: apps/tests can get
  the metrics pipeline without the tracing subscriber; actuator's `/metrics`
  works either way.
