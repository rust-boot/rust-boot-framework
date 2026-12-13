# Increment 13 Plan — Umbrella & Release Polish

**Sources:** progress-plan §5 (Increment 13), `lld/03 §9` (rejection gap),
increment-12 plan (deferred items), `hld/01` crate/metadata notes.

**Scope decisions (agreed 2026-11-28):** hygiene **plus** the two gaps increment 12
queued. `#[rust_boot_framework::main]` registration ergonomics stay out (deferred, recorded).

## Design decisions taken up front

- **D1 — MSRV = `1.89`, derived not guessed.** Resolved-graph analysis: `uuid
  1.29.3` (a **direct** `rust-boot-core` dependency) declares `rust-version =
  "1.89.0"`; every other non-target-gated dep is ≤1.88 (`tokio` 1.85,
  `thiserror` 1.77, `axum` 1.80, `icu_*`/`sha2`/`darling` 1.88). The graph also
  contains `windows-* 0.100` / `generator 0.8.12` asking **1.95**, but those are
  Windows/`loom`-gated and irrelevant to the targets we build. Local toolchain is
  1.90, so **1.89 is not compile-verified here** — the CI matrix carries a `1.89`
  job that will be the first real check, and the pin is documented as such rather
  than presented as proven.
- **D2 — metadata lives in `[workspace.package]`, every crate inherits.**
  `cargo package` currently warns *"manifest has no documentation, homepage or
  repository"*. The repo URL is **inferred from the git identity**
  (`2444492+saurabh256@users.noreply.github.com` → `github.com/saurabh256/rust-boot`);
  there is no `git remote` configured, so this is the one value to correct in a
  single place if wrong.
- **D3 — dual `MIT OR Apache-2.0` license files** (`LICENSE-MIT`, `LICENSE-APACHE`)
  matching the field that already claims it, copyright line from git config, plus
  `license-files` so packaging ships them. The repo currently asserts a license it
  does not carry.
- **D4 — rejection normalization keeps `Router<()>` and buffers only what it
  rewrites.** A `MapResponseBody` combinator would change the body type (breaking
  `nest`/`serve`/the harness signatures); instead the layer *rebuilds*
  `axum::body::Body` for the responses it rewrites. Trigger: `status >= 400`
  **and** content-type is not already `application/problem+json` (so
  `AppError`/`not_found_fallback` responses pass through untouched — idempotent).
  Decisions inside it:
  - positioned **inside** `ContextLayer` so correlation echo/headers still apply;
  - body read capped at 8 KiB — over-cap or unreadable ⇒ pass through unchanged
    (never turn an error into a panic or a truncation bug);
  - `detail` is copied from the original body **for 4xx only**; for 5xx the body
    is dropped (`title` + `status` survive), matching `AppError`'s existing
    "sanitized for 5xx" rule (increment-5 test `internal_errors_do_not_leak_cause`);
  - new kind `https://rust-boot.dev/errors/request-rejected` (4xx) /
    reuse `…/internal` (5xx), so the vocabulary stays in one place;
  - 405 (axum's method-router rejection, empty body) also normalizes — that is a
    real inconsistency today (`lld/03 §5` comment says axum emits it).
- **D5 — the web-demo split creates a linker obligation, and it is honored
  explicitly.** Moving ~665 lines from `main.rs` into `src/lib.rs` relocates every
  `#[component]`/`#[controller]`/`HEALTH_INDICATORS`/autoconfigure slice entry
  from *always-loaded binary CGUs* into **archive-member CGUs** — exactly
  `LLD-02 §2.4`. So the lib exports `pub fn pin_registrations()` (calls one
  no-op anchor per module holding a slice entry) and **both** `main.rs` and each
  integration test call it, with the reason documented at the definition. This is
  the honest version of "add tests to the demo": without it, tests would pass or
  fail depending on what the linker happened to extract.
- **D6 — CI is one script, two front doors.** `ci.sh` is the contract (fmt,
  clippy `-D warnings` on lib targets, the test suite, the feature matrix, the
  mutual-exclusion *negative* check, `cargo package --no-verify` metadata lint);
  `.github/workflows/ci.yml` only calls it. Local and CI cannot drift, and the
  workflow works the moment a remote exists.
- **D7 — docs index is generated from the files, not remembered.** The ADR index
  lists all 19 decisions with status/date/one-line summary read from each file,
  so the index cannot silently lag the directory (it currently claims "0001..0016"
  in `lld/README.md` and `decisions/README.md` is still the blank template).

## Steps (each: code + tests + commit)

**Step 1 — packaging & metadata**
- `LICENSE-MIT`, `LICENSE-APACHE`; `[workspace.package]` += `rust-version = "1.89"`,
  `authors`, `repository`, `homepage`, `documentation`, `readme`, `keywords`,
  `categories`, `exclude`; every crate's `[package]` inherits them.
- Verify: `cargo package -p rust-boot-core --list --allow-dirty` warning gone;
  `cargo build --workspace` still green; `cargo metadata` sanity.
- Commit: `chore: Increment 13 step 1 — license files, publishable metadata, derived MSRV`

**Step 2 — rejection → ProblemDetail (closes lld/03 §9)**
- `rust-boot-web/src/problem.rs`: `ProblemLayer`/`ProblemService` +
  `normalize_problem_response`; wire into `build_root_router` (inside
  `ContextLayer`), export `problem_layer` from web root.
- Tests (web): 400 path-rejection becomes problem+json with detail; 400 JSON
  rejection likewise; 405 normalizes; already-problem 404 untouched (byte-stable);
  2xx untouched (body + content-type intact); 5xx body **not** echoed; oversized/
  unreadable body passes through; echo header still present after rewrite.
- Flip the increment-12 assertion in `rust-boot-test/tests/web_slice.rs` (that test
  was written to fail the day this landed) and update `lld/03 §9`.
- Commit: `feat(web): Increment 13 step 2 — normalize axum-native rejections into problem+json`

**Step 3 — web-demo becomes a library + real tests**
- Split into `src/lib.rs` + modules (`config`, `clock`, `model`(orders/audit),
  `migration`, `bootstrap`, `health`, `controllers`, `backend`, `app`);
  `main.rs` → thin binary calling `web_demo::run().await` +
  `pin_registrations()`.
- `examples/web-demo/tests/api.rs` on the harness: `/hello`, POST `/orders`
  happy path + 409/validation rejection problem shape, `GET /orders`, `/propagate`
  (correlation+trace+bearer forwarding against the in-process backend),
  `/admin` 401/403, `/actuator/health` + `/actuator/env` redaction — replacing the
  curl checklist with regressions.
- Live smoke still run once by hand (the demo's purpose is a runnable app).
- Commit: `refactor(examples): Increment 13 step 3 — web-demo as a lib so the demo is regression-tested`

**Step 4 — CI**
- `ci.sh`: fmt --check, clippy `-D warnings` (lib targets), `cargo test --workspace`,
  feature matrix (`core` only, `web`, `http-client`, `data-seaorm`, `data-sqlx`,
  `actuator`, `messaging`, `test`, `test-web`, all-at-once), negative
  mutual-exclusion assertion (expect the named `compile_error!`),
  `cargo package --no-verify --allow-dirty` metadata check, `cargo doc` (optional
  `--no-deps`) for intra-doc-link breakage.
- `.github/workflows/ci.yml`: stable + `1.89` (D1's real check) × the same script,
  with `-D warnings` off for the MSRV job (older rustc ⇒ newer-lint noise).
- Run `./ci.sh` locally until green; record results in this file.
- Commit: `ci: Increment 13 step 4 — one script, two front doors (fmt/clippy/test/feature matrix/MSRV)`

**Step 5 — docs reconciliation**
- `docs/decisions/README.md`: real index (19 ADRs: status, date, decision line,
  links) + template kept below; `docs/lld/README.md`: reconciled list 01–08 and
  ADR range; README quickstart (add the harness + messaging pointers, the new
  test command), status block through 13; progress-plan header/§5/§8; plan notes.
- Commit: `docs: Increment 13 complete — ADR index, lld reconciliation, README/plan sync`

## Definition of done

- `cargo package --no-verify` produces no metadata warning for any published crate;
  `ci.sh` passes locally end to end.
- Every 4xx/5xx a client can receive from a rust-boot router is
  `application/problem+json`; increment 12's known-gap assertion now asserts the
  fixed behavior.
- `examples/web-demo` has real automated tests through the harness (no curl-only
  verification) and still runs live.
- `rust-version = "1.89"` pinned with its derivation recorded; CI runs it.
- ADR index and LLD status blocks match the directory as it exists.

## Risks

| Risk | Mitigation |
|---|---|
| MSRV pin is unverified locally (1.90 only) | CI `1.89` job is the check; if it fails, the pin moves to what CI proves and D1 records the correction |
| The problem layer buffers bodies and could mask streaming | Only `>= 400` with a non-problem content-type; 8 KiB cap; any read failure passes the original response through untouched |
| Splitting the demo changes slice loading (LLD-02 §2.4) and tests could silently see fewer components | `pin_registrations()` called by both the binary and each test file; one test asserts `/actuator/components` + health indicators are actually present, so a dropped CGU fails loudly |
| Inferred repository URL is wrong | Single point of truth in `[workspace.package]`; flagged in D2 for a one-line fix |
| CI matrix is slow (15 crates, feature combos) | Matrix entries use `cargo check` for combinations and full `test` only for the default + `web`/`data-*` sets |

---

## Implementation notes (recorded during 13)

- **D1's MSRV holds, and is now verified rather than derived-only.** After pinning
  1.89 the toolchain was installed and
  `rustup run 1.89 cargo check --workspace --all-targets` came back clean. Two facts
  came out of it: `uuid 1.29` really is the binding constraint, and **`cargo +1.89`
  does not work with a Homebrew cargo** (only rustup's shim understands
  `+toolchain`), so `ci.sh` prefers `rustup run <MSRV>` and falls back to
  `cargo +<MSRV>`. Getting that wrong reports a toolchain problem as a code failure —
  exactly the noise that trains people to ignore CI.
- **A gate found a broken member that 262 passing tests had hidden.**
  `rust-boot-data-diesel` does not compile **standalone**: `diesel-async 0.5.2`
  calls `futures_util::try_join!` without enabling the feature that provides it.
  `cargo test --workspace` passed because workspace feature unification pulls
  `futures-util` (with the right features) in via sqlx/tokio — green by accident,
  broken for anyone doing `cargo add`. Fixed with an explicit `futures-util`
  dependency (commented as the upstream gap it is), and the matrix now checks every
  member with `-p`, which is what a downstream resolution actually looks like.
- **License text is not something to retype.** The first `LICENSE-APACHE` draft was
  written from memory and had three real wording deviations (the grant adjectives
  "perpetual, worldwide, non-exclusive, no-charge, royalty-free, irrevocable"
  missing from §2/§3, "such file" for "such entity" in §1). Replaced by fetching
  from apache.org and verifying byte-identity by checksum; `LICENSE-MIT` was diffed
  against the SPDX text with only the copyright line filled in. Legal text gets
  fetched and compared, never paraphrased.
- **`-D warnings` was unreachable before this increment**, which is how ~20 broken
  intra-doc links survived twelve increments: unqualified method links (need
  `Self::`), crate-root docs linking types no import brought into scope, `[`env`]`
  colliding with a macro of the same name (needs `mod@env`), a public doc linking to
  a private item, and - the instructive one - **two links from `rust-boot-macros` to
  `rust_boot_core`, a crate a proc-macro crate must never depend on**.
  `Self::web_slice_to` only resolves under the `web` feature, so it became plain
  text. `--document-private-items` surfaced three more that the default pass hides.
- **Thin-workflow rule vs. a stricter doc gate:** the first draft had a third CI job
  running a command `ci.sh` did not run - precisely how CI diverges from local.
  Resolved by strengthening ci.sh's single doc gate to the workspace-wide
  private-items form and deleting the extra job.
- **Splitting the demo created a linker obligation previously documented only for
  other crates.** With everything in `main.rs`, slice entries lived in always-loaded
  binary objects; in an rlib they are archive members the linker may skip silently
  (app boots, serves 404s). Hence `pin_registrations()`, plus assertions that
  `/actuator/components` lists `Greeter`/`DbBootstrap`/the autoconfigure CGU's
  `HttpConfig` and that `/actuator/health` carries both indicators - so an anchoring
  regression fails a test instead of halving the demo.
- **Three test expectations were wrong, and all three were mine, not the code's:**
  - `traceparent` is **continued, never originated**: without an installed OTel
    pipeline there is no trace to inject, because core's fallback needs ids that
    already exist on the context. The demo test now sends an inbound `traceparent`
    and asserts continuation.
  - `/actuator/env` masks a matching key's **whole subtree**, so `secrets` collapses
    to `[REDACTED]` rather than masking its child, and `authorization` (a pattern
    word) hides `context.propagation.authorization` including `allowed-hosts`.
    Fail-safe over-redaction; asserted as-is with the reason.
  - `Json` must be the **last** extractor in a handler (it consumes the body), so a
    `Json<T>`-first fixture fails axum's `Handler` bound.
- **`nest("/")` is invalid in axum 0.8** ("use merge instead"), so `TestServer`
  exposes both `nest(path, ..)` and `merge(..)`.
- **ADR-0018 is accepted but unbuilt.** `experimental-transactional` is declared in
  `rust-boot-macros` and mapped by the umbrella, and nothing is gated on it - no
  macro exists. ADR-0018 now carries an implementation-status section and the index
  lists it in the divergence log. Deferring to 6b is fine; rediscovering this by
  accident during 6b is not.
- **Tests:** 229 to 262 (+7 web unit on `normalize`, +7 web integration through
  `build_root_router`, +18 demo; and increment 12's deliberately-failing gap
  assertion now asserts the fixed invariant).

---

## Addendum (2026-12-12) — post-13 fix: `#[main]` exit status / destructor bypass

Triggered by re-reading `design-and-code-analysis.md` §4.3 (a Priority-1 item that was
never carried into this roadmap) against current code. It was still there.

- **D8 — entry points return a status; they never call `process::exit`.** The generated
  `#[main]` wrapper moved to `fn main() -> std::process::ExitCode` with an explicit
  `drop(__rust_boot_rt)` before reporting. Rationale, in the order that matters:
  `process::exit` runs **no** destructors, so the runtime is abandoned rather than
  dropped; dropping the runtime is what joins workers and drops still-pending task
  futures; and under ADR-0015 a transaction guard's rollback *is* its `Drop` (ADR-0009
  forbids awaiting in the guard). So the old code could leak an open transaction on the
  error path. `ExitCode::FAILURE` is status 1, so nothing external moves.
  Recorded as constraint #10 in progress-plan §6.
- **What the original finding overstated:** the container's own cleanup was never at
  risk — `run_with` already runs `ctx.stop()` (reverse order) before returning `Err`.
- **What it understated, and what the fix actually buys:** pending-task destructors.
  Proven, not asserted: the new test spawns a task, yields until it is parked holding a
  guard, fails startup, and asserts the guard's `Drop` ran.
- **Second instance, in app code:** `web-demo`'s `main` called `process::exit(1)` while
  `ObservabilityGuard` was alive — that guard's `Drop` calls `force_flush()`, so the
  spans explaining the failure were discarded on precisely that path.
- **A diagnostic had been teaching the wrong thing:** `#[main]` rejected a non-`()`
  body with "report errors via Lifecycle hooks or `process::exit`". Rewritten to point
  at Lifecycle failure or the explicit `run` path.
- **Regression lock + its negative control.** `rust-boot-macros/tests/main_exit.rs`
  (single sequential test: linkme slices, atomics and the global subscriber are
  per-binary). Reintroducing `process::exit(1)` does not merely fail the assertion —
  the **test binary dies** (`process didn't exit successfully … exit status: 1`), so the
  harness cannot report. That asymmetry is the clearest possible evidence for the
  finding.
- **Test-count:** 262 → 263.
- **Deliberately out of scope:** the rest of that analysis document was *not*
  re-audited (§4.1 clippy counts, §4.4 camelCase relaxed binding, §3.1 LTO/wasm
  exposure, §5 advice). A currency banner now says so at the top of the doc, and the
  item is queued in progress-plan §8.
