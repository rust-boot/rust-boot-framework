# Increment 9 Plan — Security (ADR-0013, thin; scoped by HLD-01 N5)

**Sources:** ADR-0013, HLD-04 §4–5, LLD-03 §3 (target stack names `AuthLayer`),
LDD-06 mapping rows (`Security filter chain | auth middleware +
CurrentUser/RequireAuth | partial`), progress-plan Increment 9 checklist,
HLD-01 **N5 (out-of-scope: full Spring Security / method security / claims)**.

**Scope decisions (agreed):**
- **Extractors only** — no `AuthLayer` tower middleware, no `Principal`/roles
  model. Typed bearer extraction + a guard extractor; enforcement is
  per-handler, exactly what N5 blesses ("middleware + extractors covers the
  real need").
- **Bearer strip lives in the security crate**, not core:
  `SecurityContext` keeps storing the raw `Authorization` header value
  (propagator unchanged). Known consequence, accepted: the
  `TokenExchanger::exchange` `incoming` still carries the full
  `"Bearer <token>"` header value — documented, not silently "fixed" in core.
- **Increment 9 only** — no sweep of the stale "authorization→SecurityContext
  DEFERRED" comments in web/propagator as separate work (they become
  increment-9 docs-sync items instead).

## What already exists (9 does NOT rebuild it)

- `SecurityContext` (core): `!Clone`, `SecretString` (ADR-0013), redacted
  `Debug`, `authorization()/expose_authorization()` — shipped increments 1–4.
- Inbound population: core `DefaultPropagator::extract` already writes the raw
  `authorization` header into the context (propagation.rs:245) and web's
  `ContextLayer` calls it — so **bearer → SecurityContext already flows at
  runtime**; what was missing is the typed handler surface. This is the real
  "wire SecurityContext into web extraction" story: it is *populated*, we add
  the *consumer*.
- Outbound forwarding: http-client allow-list gating (increment 7).
- Redaction serde helpers: `serialize_secret_redacted` (increment 8).

## Deliverable: `rust-boot-security` (first real code in the crate)

Dependency direction: `rust-boot-security → { rust-boot-core, rust-boot-web,
axum, http }`. Acyclic (web does not depend on security; umbrella `web`/
`security` features pull both).

- **`Bearer`** — parsed credential. Holds
  `{ scheme: BearerScheme, token: SecretString }`? No: scope = bearer only.
  `Bearer { raw: SecretString, token: SecretString }` where `token` is the
  scheme-stripped value. API:
  - `Bearer::from_authorization(raw: &SecretString) -> Result<Bearer, AuthError>`
    — splits `"<scheme> <value>"` once, case-insensitive scheme compare,
    requires the `bearer` scheme; malformed → `AuthError::Malformed`
    (→401) without echoing the value (ADR-0013: no secret in the error).
  - `token_secret() -> &SecretString` (opaque), `token()` accessor requires
    `ExposeSecret` at the call site — deliberately awkward, auditable.
  - `Debug` redacts both fields (`[REDACTED]`), no `Clone`/`PartialEq`.
- **`RequireAuth`** (unit extractor) — presence guard:
  `current_context()?.security().authorization()` present ⇒ ok, else
  `AppError::Unauthorized` (401, RFC 7807 body for free). Does NOT parse the
  scheme (presence, not validity — N5).
- **`CurrentUser`** (extractor) — parse-and-provide: reads the context
  bearer and runs `Bearer::from_authorization`, yielding `CurrentUser(Bearer)`.
  Missing bearer → 401; bearer scheme absent/malformed → 401 `Unauthorized`
  (with an opaque detail). Handlers get the typed token.
- **Error mapping:** extractors' `Error = AppError` (reuse the 401/403
  variants + `ProblemDetail`; no new HTTP error machinery).
- **Redaction utilities (crate-local, tiny):**
  `mask_authorization_header(&str) -> String` (for diagnostics/logging —
  keeps first word, masks value: `"Bearer ****"`) + a unit test; the
  `SecretString` serde helpers stay in observability (increment 8, already
  documented there — no move).
- **Feature/UI wiring example (web-demo):** add an `AdminController` with
  `#[get("/secret")] fn read(user: CurrentUser, _auth: RequireAuth)` and
  `#[get("/public")]` (no guard), registered normally; live-verify
  401 without bearer, 200 with `Authorization: Bearer <t>`, 401 on
  `Authorization: Basic xyz` (scheme mismatch). Umbrella already pulls
  `dep:rust-boot-security` under the `web` feature.

## Wiring + graph integration

- No macro changes: extractors are plain `FromRequestParts` impls over axum
  (mirrors `rust-boot-web::Inject`, `T: ?Sized` not needed here).
- No core changes.
- `rust-boot-framework` umbrella: keep existing `security`/`web` feature wiring;
  web-demo now lists `rust-boot-security = { workspace = true }` directly.

## Definition of done

- New tests, all green with the existing 135:
  - security unit: `Bearer` parse cases (scheme case-insensitive, whitespace
    variants, missing value, `token` redaction in Debug, no Clone).
  - extractor tests via `axum::Router::oneshot` (the Increment-5 harness):
    `RequireAuth` 401/200; `CurrentUser` typed token reaches the handler;
    wrong scheme → 401; error bodies are `application/problem+json`.
  - integration: ContextLayer-populated bearer → extractor sees it
    (proves the "wire into web extraction" leg end-to-end).
- `cargo test --workspace` green (135 + new), clippy clean, fmt clean.
- web-demo: `/admin/secret` live-verified 401 vs 200 with bearer.
- Docs: progress-plan increment 9 → ✅, README Implemented table row
  (auth extraction), LLD-03 §3 note that extractors (not AuthLayer) are the
  shipped enforcement, mapping-table row status partial→shipped-within-N5,
  ADR-0013 note: consumers shipped; known limitation recorded
  (TokenExchanger receives raw header value; validation deliberately absent
  per N5).

## Risks

| Risk | Mitigation |
|---|---|
| Scope creep toward real auth (JWT/roles) | Hard rule: this increment adds ZERO validation. Any token *verifier* needs its own ADR first (touches N5). |
| Secret leakage via error/detail strings | Errors carry fixed `Unauthorized` text; ADR-0013 tests assert Debug + error messages contain no token bytes. |
| `CurrentUser` name implying identity | Documented at the type: "bearer credential, not a principal — see HLD-01 N5". |
| web↔security dep drift | security→web (one direction only), verified acyclic. |

---

## Implementation notes (recorded during 9)

- **Found while building:** `secrecy` 0.10 DOES implement `Clone for
  SecretString` — the ADR-0013/LLD-01 "deliberately does not implement
  `Clone`" premise is wrong about the library. Not patched into core
  (out of 9's scope); recorded as an implementation note on ADR-0013 +
  README. The ADR's intent survives via the *correct* mechanisms:
  `Serialize` is marker-gated off for `str` (compile error, verified by
  the increment-8 compile_fail doctest) and `Debug`/`Display` redact.
  `Bearer` still opts `!Clone` at its own level as extra discipline.
- **`FromRequestParts` shape caught at compile:** axum 0.8 uses RPITIT —
  the rejection associated type is `Rejection: IntoResponse` (not
  `Error`+`Future`); first draft used the 0.6-era names and failed
  loudly. Reusing `AppError` as `Rejection` is what makes security→web
  a dependency — documented as intentional, mirroring
  spring-security-web→spring-web.
- **The "wire SecurityContext into web extraction" checklist item was
  already satisfied at runtime** (core propagator `extract` populates it,
  increment 5); what was missing was the typed consumer + an honest
  module-doc correction. 9 delivered both — flagged here so the commit
  chain isn't read as re-wiring extraction.
- **Known accepted consequence of the "strip in security crate" call:**
  `TokenExchanger::exchange(incoming=…)` receives the FULL header value
  (`"Bearer <t>"`), not the bare token — the exchanger implementation
  must strip. Re-recorded in LLD-07 docs sync if needed.
