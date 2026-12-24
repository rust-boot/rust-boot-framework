# 0030. Secret management via `secret-vault` in a new `rust-boot-secrets` crate

- **Status:** accepted (built 2026-12-25)
- **Date:** 2026-12-25
- **Builds on:** ADR-0001 (a starter is a feature group), ADR-0007 (`linkme` registration),
  ADR-0008 (`TypeId`-only DI), ADR-0013 (`SecretString` via `secrecy`), ADR-0014
  (startup fail-fast), ADR-0019 (trait-object DI seam), ADR-0028 (boundary crate +
  Cargo-feature-selected providers).
- **Implements:** [issue #4](https://github.com/rust-boot/rust-boot-framework/issues/4)
  — "Secret manager support" (scope revised below).

## Context

rust-boot gets configuration from Figment (`application.{toml,yml}`, profile files,
`RUST_BOOT_*` environment variables, CLI args), binds typed sections with
`#[config(prefix = "…")]`, and exposes the merged snapshot through `Config` and
`/actuator/env`. That is the right lifecycle for ordinary settings (hosts, ports, URLs,
flags) and the wrong one for live secrets:

- a secret value must never be logged, serialized into diagnostics, or shown by
  `/actuator/env`;
- it may come from a remote store and must therefore be fetched asynchronously;
- it needs secure in-memory storage, optional memory encryption, caching and rotation;
- access should be explicit and auditable.

Issue #4 originally proposed `SecretProvider` in `rust-boot-core`, Figment-level secret
resolution before `#[config]` deserialization, `Refreshable<T>` in core, and a set of
hand-written provider modules. A follow-up survey found that the
[`secret-vault`](https://crates.io/crates/secret-vault) crate already provides the hard
parts: multiple secret sources (AWS Secrets Manager, Google Secret Manager, Azure Key
Vault, HashiCorp Vault KV v2, environment variables, files), an in-memory store,
caching, refresh, namespaces, snapshots, and optional AEAD/KMS memory encryption.

### Verified facts about `secret-vault`

The survey cited version 3.3; the current release on 2026-12-25 is **3.4.0**
(published 2026-12-11). Both 3.3.0 and 3.4.0 declare `rust-version = "1.99"`.

API facts checked against the 3.4.0 source:

- `SecretVaultBuilder::with_source(source).with_encryption(encryption).build()` is
  **synchronous** and returns `SecretVaultResult<SecretVault<S, E>>`.
- `SecretVault::refresh()`, `refresh_only(predicate)`, `refresh_only_not_present()` and
  `SecretVaultView::get_secret_by_ref()` are **async**.
- Source constructors are mixed: `InsecureEnvSource` and `FilesSource` are synchronous;
  `AwsSecretManagerSource::new` / `GcpSecretManagerSource::new` are async;
  `HashiCorpVaultSource` is synchronous (with `from_env`);
  `AzureKeyVaultSource::new(vault_url, Arc<dyn TokenCredential>)` is synchronous but
  requires a credential supplied by application code (`secret-vault` deliberately does
  not depend on `azure_identity`).
- The vault is generic over `S: SecretsSource` and `E: SecretVaultEncryption`; the value
  it stores is `secret_vault_value::SecretValue` (zeroizing bytes), not a string.
- Feature names relevant to us:
  `aws-secretmanager`, `gcp-secretmanager`, `gcp-tls-roots`,
  `gcp-tls-webpki`, `azure-keyvault`, `hashicorp-vault`, `rustcrypto`, `ring`,
  `aws-lc`, `aws-lc-fips`. `gcp-secretmanager` alone fails to compile unless one of
  `gcp-tls-roots` / `gcp-tls-webpki` is enabled. `hashicorp-vault` enables
  `hashicorp-vault-tls-roots` + `hashicorp-vault-tls-aws-lc-rs`;
  `azure-keyvault` enables `azure-keyvault-tls-aws-lc-rs`.

### Constraints from this repository

1. `Config::load()` and `AppContext::build()` are **synchronous**. Async work begins at
   `AppContext::start()` (`Lifecycle::start`) and in `rust_boot_core::run_with`.
2. `AutoConfigureFn = fn(&mut ContextBuilder, &Config) -> Result<(), ContextError>` is
   synchronous and may only default **sync-constructible** values (LLD-02 §2.1). This is
   why datasources are registered in `main()` and remote cache clients connect lazily.
3. DI is `TypeId`-only. Trait objects are registered with
   `ContextBuilder::register_dyn` / `add_dyn` and resolved as
   `Arc<dyn Trait + Send + Sync>` (ADR-0019). There are no qualifiers.
4. `rust-boot-core` is the dependency hub; it must not acquire cloud SDK dependencies.
5. The workspace MSRV is `1.94` (`Cargo.toml`), verified by the `MSRV` job in `ci.sh`,
   which reads `[workspace.package].rust-version`. The current local toolchain is
   1.100.1.
6. `secret-vault`'s own README explicitly warns against broad version requirements so a
   new minor release is never pulled in without an audit.

## Decision

### 1. One new crate: `rust-boot-secrets`

No `rust-boot-config` crate is created, no existing crate is split, and no per-provider
crates are created. `rust-boot-secrets` is the boundary crate (the `rust-boot-cache`
analogue) that owns the framework-facing API and the `secret-vault` adapter.

```text
rust-boot-core/                  unchanged (no secret-vault dependency)
rust-boot-secrets/               NEW
  ├── SecretManager              object-safe async runtime retrieval API
  ├── SecretRef                  non-sensitive secret locator (config-bindable)
  ├── SecretsConfig              `secrets.*` configuration
  ├── SecretVaultManager         default SecretManager backed by secret-vault
  ├── SecretVaultLifecycle       #[component(lifecycle)] warm-up / auto-refresh / stop
  └── SecretError
rust-boot-autoconfigure/         `secrets` module: binds config + registers default manager
rust-boot-framework/             umbrella `secrets` feature (+ provider feature aliases)
```

Dependency direction is one-way:

```mermaid
flowchart TD
    core["rust-boot-core"]
    secrets["rust-boot-secrets"]
    autoconf["rust-boot-autoconfigure"]
    boot["rust-boot-framework"]
    sv["secret-vault (external)"]

    secrets --> core
    secrets --> sv
    autoconf --> core
    autoconf -. optional feature secrets .-> secrets
    boot --> autoconf
    boot -. optional feature secrets .-> secrets
```

**Normative rule:** `rust-boot-core` never depends on `secret-vault` or
`rust-boot-secrets`. The secret boundary and all cloud SDKs stay in the
`rust-boot-secrets` branch of the graph.

### 2. Two stores: secret values never enter `Config` / Figment

The framework owns configuration lifecycle and dependency injection; `secret-vault` owns
secret retrieval and secure in-memory storage. Ordinary configuration stays in Figment;
secret values live only in `secret-vault`'s store behind `SecretManager`.

- `#[config]` structs may contain **references** (`SecretRef`, a locator such as
  `payment-service/db-password`) but never secret values.
- No Figment provider, no `Config` merge, no `SecretProvider` trait in `rust-boot-core`,
  no pre-deserialization resolution.
- Consequently `/actuator/env` can only ever show locators (and the actuator's
  secret-key redaction masks the `secrets.*` / `password.*` subtrees as defense in depth).

`SecretProvider` from issue #4 is therefore **not** adopted as a core trait. The framework
vocabulary is `SecretManager` (runtime access) and `SecretRef` (configuration locator).

### 3. Public API: `SecretManager` + `SecretRef` + existing `SecretString`

`rust-boot-secrets` exposes three concepts to application code:

1. **`SecretString`** — the existing `secrecy::SecretString` re-exported by
   `rust-boot-core` (ADR-0013). No new secret wrapper is introduced. It redacts in
   `Debug`/`Display`, zeroizes on drop, and does not implement `Serialize`; access is via
   `ExposeSecret`.
2. **`SecretRef`** — a non-sensitive locator carrying the secret name plus optional
   version, namespace, `required`, `auto-refresh` and `allow-in-snapshots` flags; it
   deserializes from either a plain string or a mapping
   (`{ secret-ref: "payment-service/db-password", auto-refresh: true }`).
3. **`SecretManager`** — an object-safe async trait, registered as
   `Arc<dyn SecretManager + Send + Sync>` (the same DI key shape as
   `dyn CacheManager + Send + Sync`), which resolves a `SecretRef` to a `SecretString`.

The proposed `#[secret_ref("…")] pub password: SecretString` field attribute is **not**
part of v1. Resolving a `SecretString` during `#[config]` construction would require
asynchronous source access inside synchronous `AppContext::build()` and would put secret
values back into ordinary config structs (and make them non-rotatable snapshots). v1 binds
`SecretRef` fields and resolves through `SecretManager` when a value is needed. A macro
could be layered on later only if an async pre-build phase is introduced (see Alternatives).

### 4. Bootstrap: synchronous construction, lazy async initialization, lifecycle refresh

The proposed "`SecretVaultInitializer` before beans are constructed" cannot be implemented
without changing `AppContext::build()` to async. The decision instead preserves the existing
sync build and follows the cache precedent:

1. **Auto-configuration** (`order 50`, before cache `150` and http-client `200`) binds
   `secrets.*`, validates the selected provider/encryption against compiled-in features,
   and registers `SecretVaultManager` as `dyn SecretManager + Send + Sync` unless the
   application already registered one (back-off, `@ConditionalOnMissingBean` analogue).
   `SecretVaultManager` construction is synchronous; it stores config and initializes the
   underlying vault lazily in a `tokio::sync::OnceCell`.
2. **Config components** (`SecretsConfig` and the application's own `#[config]` structs)
   bind synchronously. Only `SecretRef` locators are bound; no secret is fetched.
3. **Regular components** are constructed synchronously and may inject
   `Arc<dyn SecretManager + Send + Sync>`.
4. **`AppContext::start()`** runs `SecretVaultLifecycle::start()`: it performs the eager
   initial refresh of configured refs when `secrets.eager-refresh` is true and starts the
   optional periodic refresher. Any component's first `get`/`require` also triggers lazy
   initialization and loading of the requested reference, so correctness does not depend
   on lifecycle hook order.
5. On shutdown, `SecretVaultLifecycle::stop()` stops and awaits the background refresher.

`get`/`require` are the fail-closed path: a missing required secret is an error, never an
empty string or a config fallback.

### 5. Providers, encryption and version pin

`rust-boot-secrets` depends on

```toml
secret-vault = { version = "=3.4.0", default-features = false }
secret-vault-value = { version = "=1.0.4", features = ["hex"] }
```

The pins are exact because the README asks for audited versions; `secret-vault-value` is
a direct dependency only because `SecretVaultEncryption`'s signature exposes
`secret_vault_value::SecretValue` and `secret-vault` does not re-export it. Both are
re-audited together before any bump.

Provider and encryption capability is compile-time via features:

| `rust-boot-secrets` feature | Enables | Notes |
|---|---|---|
| (none) | `secret-vault` base | environment and file sources |
| `aws` | `secret-vault/aws-secretmanager` | AWS Secrets Manager |
| `gcp` | `secret-vault/gcp-secretmanager`, `secret-vault/gcp-tls-roots` | GCP Secret Manager; `gcp-tls-roots` is required or `secret-vault` fails to compile |
| `azure` | `secret-vault/azure-keyvault` | Azure Key Vault; credential supplied by application code |
| `vault` | `secret-vault/hashicorp-vault` | HashiCorp Vault KV v2 (token via `VAULT_*` env) |
| `memory-encryption` | `secret-vault/rustcrypto` | AEAD in-memory encryption with the pure-Rust RustCrypto backend |

`rustcrypto` is chosen for memory encryption because it is pure Rust and matches the
workspace's existing `rust_crypto` choice for JWT; it needs no C compiler or CMake.
`aws-lc`, `ring` and KMS envelope-encryption features remain opt-in follow-ups.

The active provider is `secrets.provider` (default `env`, matching `secret-vault`'s
`InsecureEnvSource`: development only); `secrets.encryption` is `none` (default) or
`aead`. A selected provider/encryption whose feature is not compiled in is a startup
`ContextError::Config`, never a silent fallback. Provider credentials come from the
provider's normal environment/SDK/credential chain, not from `secrets.*` config.

### 6. MSRV moves from 1.94 to 1.99

`secret-vault` 3.3.0 and 3.4.0 both declare `rust-version = "1.99"`; 3.4.0 is what we pin.
The workspace MSRV therefore moves from `1.94` to `1.99` when `rust-boot-secrets` is added
(`[workspace.package].rust-version`; `ci.sh` reads the value from `Cargo.toml`).
Remaining on 1.94 while using `secret-vault` 3.x is not possible; the only way to keep
1.94 would be to abandon `secret-vault` and re-implement providers, which this ADR rejects.

### 7. Refresh and rotation

- `secrets.refs` declares references to load eagerly (and optionally with
  `auto-refresh: true`); `secrets.refresh-interval-secs` turns on the background
  refresher (`None` or `0` = off); `secrets.eager-refresh` (default `true`) controls the
  initial refresh during `Lifecycle::start`.
- `get`/`require` return a `SecretString` snapshot. Rotation updates the vault's store;
  callers observe the new value by asking `SecretManager` again. Config structs do not
  hold secret values, so nothing stale is captured at construction.
- A failed background refresh is logged (secret names only, never values) and leaves the
  last good value in the store. A failed `warm_up` fails startup through `Lifecycle`.
- For v1 the framework timer calls `SecretVault::refresh_only(|r| r.auto_refresh)`.
  `SecretVaultAutoRefresher` is not used directly because it requires a concrete
  `Arc<SecretVault<S, E>>` while the manager needs a `RwLock` around the vault to allow
  lazy reference registration; no caching, encryption, source or provider logic is
  re-implemented.

### 8. Test seam

`TestApp`'s isolated config (`no_files`, no env/args) plus the default `env` provider with
empty `secrets.refs` performs no I/O. Tests substitute a manager with
`TestApp::replace_dyn::<dyn SecretManager + Send + Sync>(Arc::new(MockManager))` (ADR-0019);
`rust-boot-secrets` also ships `InMemorySecretManager` for deterministic tests.

## Alternatives considered

- **Create `rust-boot-config` and move the existing Figment code into it.** Rejected: the
  configuration implementation already lives in `rust-boot-core`; a new crate would be churn
  without a functional gain.
- **Merge secret values into Figment before `#[config]` deserialization (issue #4's
  original sketch).** Rejected: it puts plaintext secrets into `Config` (which derives
  `Debug` and feeds `/actuator/env`), makes rotation impossible for already-bound structs,
  and requires async work inside the synchronous config/build path.
- **Define `SecretProvider` and `Refreshable<T>` in `rust-boot-core`.** Rejected for v1:
  the core should not own a secret abstraction or a cloud-facing trait; the
  `rust-boot-secrets` boundary is sufficient, and `secret-vault` already owns refreshable
  encrypted storage.
- **Write our own provider abstraction and provider implementations.** Rejected: it
  duplicates `secret-vault`'s sources, zeroization, caching and AEAD encryption; the
  framework adds no value there. A provider abstraction can be introduced later if the
  adapter needs to support a second backend.
- **Separate crates per provider (`rust-boot-secrets-aws`, …).** Rejected: `secret-vault`
  already feature-gates the SDKs, and the framework adapter is shared; features keep the
  default dependency tree small.
- **Make `AppContext::build()` async to resolve secrets before bean construction.**
  Rejected: it is a breaking change across the workspace and tests, and eager preloading is
  not required for correctness if reads are lazy. `Lifecycle::start` provides fail-fast
  warm-up.
- **Support `#[secret_ref] pub password: SecretString` in v1.** Rejected/deferred for the
  same sync-build reason; v1 uses `SecretRef` + `SecretManager`.
- **Use `secret-vault` 3.3 or a broad `3` requirement.** Rejected: 3.4.0 is the current
  audited release and the README explicitly warns against broad version requirements.
- **Keep MSRV 1.94.** Rejected: incompatible with `secret-vault` 3.3/3.4 (`rust-version =
  "1.99"`).
- **Config-driven Azure credential.** Rejected: `secret-vault` intentionally requires an
  application-supplied `TokenCredential`; v1 supports Azure through the programmatic
  manager builder and allows the application to register its own manager.

## Consequences

**Easier:**

- One new framework crate; AWS/GCP/Azure/Vault/env/file retrieval, caching, memory
  encryption and refresh are provided by a maintained library rather than reimplemented.
- Secret values never appear in `Config`, `Debug` output, logs or `/actuator/env`; the
  only framework representation is `SecretRef`, which carries no secret material.
- Applications can replace the manager through the existing `register_dyn` seam, and tests
  need no network.
- The default build stays small: cloud SDKs are opt-in Cargo features.

**Harder / trade-offs:**

- **MSRV bump** from 1.94 to 1.99 affects the whole workspace, README's housekeeping
  section and the CI MSRV job.
- Secret resolution is asynchronous: constructors cannot hold resolved `SecretString`
  fields; consumers must inject `SecretManager` and `await` at use time or in
  `Lifecycle::start`. Components that need secrets before serving should call them during
  startup.
- `get` returns snapshots; rotation is observed only when the value is fetched again.
- `AppContext::build()` cannot fail fast on a remote secret outage; `Lifecycle::start`
  (eager refresh) is the fail-fast point.
- Async source creation and refresh happen lazily inside `SecretVaultManager`; a
  misconfigured cloud SDK surfaces at startup warm-up or first access, not during
  `ContextBuilder::build` (feature/config-shape validation still happens at build).
- `secret-vault` and `secret-vault-value` are pinned exact versions and must be re-audited
  for every bump; provider SDK compile time and binary size grow when their features are
  enabled.
- Memory encryption's AEAD key is generated in memory and lives for the process lifetime;
  KMS envelope encryption is a follow-up.

**Normative rules (do not regress):**

1. `rust-boot-core` never depends on `secret-vault` or `rust-boot-secrets`.
2. Secret values never enter `Config`/Figment or actuator output; only `SecretRef`
   locators may appear in configuration.
3. `SecretManager::get`/`require` never log or format secret values; values cross the
   boundary only as `SecretString`.
4. Auto-configuration backs off when the application registers its own
   `dyn SecretManager + Send + Sync`; a configured provider/encryption whose Cargo
   feature is not compiled in is a startup error.
5. Provider selection is compile-time (Cargo features) *and* runtime
   (`secrets.provider`); a runtime selection without the matching code must fail loudly.

## Implementation milestones

| # | Milestone | Scope |
|---|---|---|
| 1 | Add `rust-boot-secrets` | crate + `SecretManager`/`SecretRef`/`SecretError`/`SecretsConfig` + env/files sources + tests |
| 2 | Integrate `secret-vault` | `SecretVaultManager`, type erasure, lazy init, `SecretRef` → `SecretVaultRef`, value conversion |
| 3 | Autoconfigure & DI | `rust-boot-autoconfigure/src/secrets.rs`, back-off, `SecretVaultLifecycle`, umbrella features/anchor |
| 4 | AWS Secrets Manager | `secrets-aws` feature, async source creation, config validation |
| 5 | Refresh & rotation | `warm_up`, periodic `refresh_only`, stop on shutdown, rotation tests |
| 6 | GCP, Vault, Azure | GCP/Vault config providers; Azure via programmatic credential |
| 7 | Memory encryption | `secrets-memory-encryption` feature + `encryption: aead` |
| 8 | `#[secret_ref]` / resolved fields | deferred until an async pre-build phase is designed |

## Implementation note (2026-12-25)

Built as designed: `rust-boot-secrets` (features `aws`, `gcp`, `azure`, `vault`,
`memory-encryption`), `rust-boot-autoconfigure::secrets` (order 50), umbrella
`secrets*` features, `SecretVaultLifecycle`, and `InMemorySecretManager`. To support
the sample's desired shape, `http-client.clients.<name>.{client-cert,client-key,ca-cert}`
accept either a literal path or `{ secret-ref: "name" }` (`TlsPath` in
`rust-boot-autoconfigure::http_client`); `resolve_tls_secret_refs` resolves the
references through `SecretManager` and `build_named_clients` applies the resulting
`NamedClientTlsPaths` overrides. The build pins
`secret-vault = "=3.4.0"` and `secret-vault-value = "=1.0.4"`. Workspace
`[workspace.package].rust-version` is now
`1.99`; `rustup run 1.99 cargo check --workspace --all-targets` passes. Milestone 8
(`#[secret_ref]` / resolved `SecretString` config fields) remains deferred.
`cargo test --workspace` is green (481 tests, 2026-12-25).

## Related

- ADR-0001: starter = feature group (why there is no `rust-boot-starter-secrets` crate).
- ADR-0007/0008/0019: linkme registration, TypeId DI, trait-object seam.
- ADR-0013: `SecretString` via `secrecy`.
- ADR-0014: startup validation.
- ADR-0028: cache boundary crate and feature-selected providers (structural precedent).
- HLD-05 `docs/hld/05-secret-management.md`, LLD-11 `docs/lld/11-rust-boot-secrets.md`.
- `secret-vault` documentation: <https://docs.rs/secret-vault> and repository
  <https://github.com/abdolence/secret-vault-rs>.
