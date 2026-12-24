# rust-boot High-Level Design — Secret Management

**Purpose:** Define how external secret material enters a rust-boot application: a
separate secret store backed by [`secret-vault`](https://crates.io/crates/secret-vault)
behind a framework-owned `SecretManager`, while ordinary configuration stays in Figment.
It specifies *what* the boundary is, how it fits the synchronous build / asynchronous
lifecycle, and which guarantees applications can rely on.

**Feeds into:** `lld/11-rust-boot-secrets.md` (types, traits, configuration, adapter),
`lld/02-rust-boot-autoconfigure.md` (the `secrets` auto-configuration module),
`lld/05-rust-boot-actuator.md` (why nothing new is needed for `/env` redaction), and
`lld/06-mapping-table.md` (Spring mapping).

**Assumes:** ADR-0030 (the binding decision), ADR-0001 (starter = feature group),
ADR-0008 (`TypeId`-only DI), ADR-0013 (`SecretString`), ADR-0019 (trait-object DI seam),
ADR-0028 (boundary crate + feature-selected providers).

---

## 1. Goals and non-goals

### 1.1 Goals

| # | Goal | What it means in practice |
|---|---|---|
| G1 | **Secrets never masquerade as config** | No secret value is stored in `Config`/Figment, formatted by `Config`'s `Debug`, or emitted by `/actuator/env`. Configuration carries only `SecretRef` locators. |
| G2 | **Reuse the mature implementation** | Retrieval, caching, memory storage, optional AEAD encryption, namespaces and refresh come from `secret-vault`; rust-boot adds the lifecycle, DI and configuration glue, not another vault. |
| G3 | **One framework-facing API** | Application code depends on `rust-boot-secrets` (`SecretManager`, `SecretRef`, existing `SecretString`), not on `secret-vault` types directly. The manager's `with_source` constructor is the advanced escape hatch for application-supplied secret-vault sources. |
| G4 | **Works with the existing synchronous build** | `AppContext::build()` stays synchronous. Vault creation is synchronous; async source creation and refresh happen lazily or in `Lifecycle`. |
| G5 | **Replaceable and testable** | The default manager is registered as `dyn SecretManager + Send + Sync`, backs off when the application supplies one, and is replaceable through `TestApp::replace_dyn`. |
| G6 | **Cheap by default** | The base crate uses only `secret-vault`'s env/file sources; cloud SDKs and encryption are opt-in Cargo features. |

### 1.2 Non-goals (v1)

| Non-goal | Reason / where it lives instead |
|---|---|
| Merging secrets into Figment before `#[config]` deserialization | Rejected in ADR-0030 §2: leaks values into config diagnostics and cannot rotate already-bound structs. |
| `SecretProvider` trait or `Refreshable<T>` in `rust-boot-core` | Issue #4's original sketch; superseded by the `rust-boot-secrets` boundary and `secret-vault`'s own refreshable store. |
| `#[secret_ref("…")] pub password: SecretString` resolved during `AppContext::build()` | Requires an async build/pre-build phase; v1 binds `SecretRef` and resolves asynchronously via `SecretManager`. |
| Writing provider code for AWS/GCP/Azure/Vault/env/files | `secret-vault` already ships them. |
| Separate provider crates | Cargo features on one boundary crate, as with cache providers (ADR-0028). |
| Secret values in `/actuator/env`, logs, `Debug`, metrics or error messages | Structurally prevented; `/env` sees locators only. |
| KMS envelope encryption, snapshots, binary secret types, health indicator | Follow-ups; see §11. |
| Replacing beans with new secret values at runtime (`@RefreshScope`) | The context store is write-once (ADR-0008); callers re-read from `SecretManager`. |

---

## 2. The two-store principle

```mermaid
flowchart LR
    subgraph Config["Config store (Figment)"]
        C1["database.host = postgres.internal"]
        C2["database.port = 5432"]
        C3["database.password = { secret-ref: payment-service/db-password }"]
    end

    subgraph Secrets["Secret store (secret-vault, in memory)"]
        S1["payment-service/db-password = SecretString (redacted, zeroized)"]
        S2["payment-service/api-token = SecretString"]
    end

    App["Application component"] --> C1
    App --> C2
    App -->|"SecretRef"| Secrets
    Config -->|"SecretManager injection"| App
```

The division of responsibility is deliberate:

| Concern | Owner | Mechanism |
|---|---|---|
| Configuration sources, precedence, profiles, typed binding | `rust-boot-core` (`Config`, `#[config]`) | Figment + serde |
| Secret locators in config | `rust-boot-secrets` (`SecretRef`) | `#[config]` fields of type `SecretRef` |
| Secret retrieval, caching, in-memory storage, encryption, refresh | `secret-vault` | Sources, store, AEAD/KMS encryption, `refresh*` |
| Framework-facing secret API | `rust-boot-secrets` (`SecretManager`) | Object-safe async trait |
| Wiring and lifecycle | `rust-boot-autoconfigure` + `rust-boot-secrets` (`SecretVaultLifecycle`) | `AutoConfigureModuleDescriptor` + `Lifecycle` |
| Dependency injection | `rust-boot-core` | `register_dyn` / `add_dyn`, keyed by `TypeId::of::<dyn SecretManager + Send + Sync>()` |

Why not Figment: secret values need a different lifecycle from ordinary settings. They may
be encrypted in memory, refreshed after rotation, fetched over the network, and have
audited access. Putting them in `Config` would also make them visible to `Config`'s
`Debug` and to every consumer of the merged snapshot, which is precisely what ADR-0013's
redaction discipline tries to avoid.

Example configuration:

```yaml
database:
  host: postgres.internal
  port: 5432
  username:
    secret-ref: payment-service/db-username
  password:
    secret-ref: payment-service/db-password

secrets:
  provider: aws              # env (default) | files | aws | gcp | azure | vault
  encryption: aead          # none (default) | aead
  refresh-interval-secs: 300
  refs:
    - payment-service/db-username
    - secret-ref: payment-service/db-password
      auto-refresh: true
  aws:
    account-id: "123456789012"
    region: eu-west-1
```

Only locators (`payment-service/db-password`) and provider settings live in config.

---

## 3. Crate boundary and dependency direction

```mermaid
flowchart TD
    boot["rust-boot-framework"] --> autoconf["rust-boot-autoconfigure"]
    boot -.-> secrets["rust-boot-secrets"]
    autoconf -.->|feature secrets| secrets
    secrets --> core["rust-boot-core"]
    secrets --> sv["secret-vault (external)"]
    autoconf --> core
    core --> macros["rust-boot-macros"]
```

- **`rust-boot-secrets`** is the boundary crate. It owns `SecretManager`, `SecretRef`,
  `SecretsConfig`, `SecretError`, the default `SecretVaultManager` adapter and
  `SecretVaultLifecycle`. It depends on `rust-boot-core` and `secret-vault`; it never
  depends on `rust-boot-web` or actuator.
- **`rust-boot-autoconfigure`** gains a `secrets` module that reads `secrets.*` from the
  already-loaded `&Config` and registers the default manager. It is feature-gated and
  backs off when the application supplied a manager.
- **`rust-boot-framework`** owns the public feature taxonomy. The umbrella feature is
  `secrets`; provider/encryption features are `secrets-aws`, `secrets-gcp`,
  `secrets-azure`, `secrets-vault` and `secrets-memory-encryption`.
- **`rust-boot-core` is untouched.** It has no secret manager, no `SecretProvider` and no
  `secret-vault` dependency. `SecretString` remains the existing `secrecy` re-export
  (ADR-0013).
- **`rust-boot-actuator` is untouched.** Since secret values never enter `Config`,
  `/actuator/env` cannot expose them; the existing key-pattern redaction remains as
  defense in depth for the `secrets.*` config section and `password`/`secret`-named keys.

The boundary is the same shape as `rust-boot-cache` (ADR-0028): a small library-owned
trait boundary, one manager implementation, provider backends selected by Cargo features,
auto-configuration registering one `dyn` singleton with back-off.

---

## 4. Bootstrap and runtime lifecycle

The research proposal drew secret initialization before bean construction. That is not
implementable without making `AppContext::build()` asynchronous. The design reconciles it
as follows:

```mermaid
sequenceDiagram
    participant App as rust_boot_core::run / run_with
    participant Cfg as Config (Figment)
    participant AC as autoconfigure::evaluate
    participant Asm as AppContext::assemble
    participant LC as SecretVaultLifecycle
    participant SM as SecretVaultManager
    participant SV as secret-vault
    participant Use as Application component

    App->>Cfg: Config::load() (sync)
    App->>AC: ContextBuilder::build() → evaluate modules (sync)
    AC->>SM: construct from secrets.* config
    AC->>AC: add_dyn::<dyn SecretManager + Send + Sync>
    AC->>Asm: construct config components (SecretsConfig, app #[config] with SecretRef)
    Asm->>Asm: construct regular components (inject Arc<dyn SecretManager>)
    App->>LC: AppContext::start() → Lifecycle::start()
    LC->>SM: warm_up() (eager refresh of secrets.refs)
    SM->>SV: lazy build source/vault via OnceCell, then refresh()
    LC->>SM: start_auto_refresh()
    App->>Use: main body / server
    Use->>SM: require(&SecretRef)
    SM->>SV: get_secret_by_ref (in-memory, async lock)
    SV-->>Use: SecretString (redacted, zeroizing)
    App->>LC: AppContext::stop() → stop_auto_refresh()
```

What happens when, and why:

| Phase | Sync/async | What happens |
|---|---|---|
| `Config::load` + `ContextBuilder::build` | sync | `secrets.*` is bound and validated; the default manager is constructed; only `SecretRef` values enter config structs. No network call is needed to build. |
| `AppContext::start` | async | `SecretVaultLifecycle::start` triggers `warm_up()` (if `secrets.eager-refresh` and refs exist) and starts the periodic refresher if `secrets.refresh-interval-secs` is set. |
| first `get` / `require` | async | If not yet initialized, `SecretVaultManager` builds the source/vault, registers the requested reference with `secret-vault` and fetches it. This makes correctness independent of lifecycle-hook ordering. |
| application body | async | Components call `get`/`require` at use time. The returned `SecretString` is a snapshot. |
| background tick | async | If configured, refreshes references marked `auto_refresh` through `SecretVault::refresh_only`. Failed ticks log and keep the last good value. |
| `AppContext::stop` | async | `SecretVaultLifecycle::stop` signals and awaits the refresher task. |

Asynchronous source construction (`AwsSecretManagerSource::new`,
`GcpSecretManagerSource::new`) happens inside the lazy `OnceCell` initializer, never in
`AutoConfigureFn`. This is the same constraint-driven split as remote caches in LLD-10:
`AppContext::build()` remains sync; a network outage cannot panic the builder; startup
fail-fast is an explicit `Lifecycle` effect.

---

## 5. Developer consumption model

A config struct holds locators:

```rust
use rust_boot_core::config;
use rust_boot_secrets::SecretRef;

#[config(prefix = "database")]
#[derive(Debug, Clone, serde::Deserialize)]
pub struct DatabaseConfig {
    pub host: String,
    pub port: u16,
    pub username: SecretRef,
    pub password: SecretRef,
}
```

A component injects the manager and resolves values when it needs them:

```rust
use std::sync::Arc;
use rust_boot_core::{component, Lifecycle, LifecycleError};
use rust_boot_secrets::SecretManager;

#[component(lifecycle)]
impl DatabaseConnectionFactory {
    pub fn new(
        config: Arc<DatabaseConfig>,
        secrets: Arc<dyn SecretManager + Send + Sync>,
    ) -> Self {
        // store both; no secret is fetched here (constructor is synchronous)
    }

    pub async fn connect(&self) -> Result<(), LifecycleError> {
        let username = self
            .secrets
            .require(&self.config.username)
            .await
            .map_err(|e| Box::new(e) as LifecycleError)?;
        let password = self
            .secrets
            .require(&self.config.password)
            .await
            .map_err(|e| Box::new(e) as LifecycleError)?;
        // use ExposeSecret::expose_secret only at the point where the driver needs &str
        Ok(())
    }
}
```

The three framework concepts used at call sites:

| API | Purpose |
|---|---|
| `SecretString` | Strongly typed, redacted, zeroizing secret value returned by `SecretManager`. The existing `rust_boot_core::SecretString`. |
| `SecretRef` | Non-sensitive locator bound from configuration. Deserializes from `"name"` or `{ secret-ref: "name", version: …, namespace: …, required: …, auto-refresh: …, allow-in-snapshots: … }`. |
| `SecretManager` | Runtime retrieval through `get(&SecretRef)` / `require(&SecretRef)`, plus `refresh()`, `warm_up()`, `registered_refs()` and auto-refresh start/stop hooks. |

`#[secret_ref]` is not implemented in v1; the `SecretRef` field is the explicit, macro-free
equivalent and works with the existing `#[config]` macro unchanged. Nested framework
config types may also accept a `{ secret-ref: "name" }` mapping where a value is resolved
asynchronously at bootstrap; the shipped example is
`http-client.clients.<name>.{client-cert,client-key,ca-cert}` (`TlsPath` in
`rust-boot-autoconfigure::http_client`), resolved by `resolve_tls_secret_refs` and applied
by `build_named_clients`. The resolved value never enters `Config`.

---

## 6. Providers, encryption and configuration surface

Provider selection has two dimensions, like cache providers:

- **compile time** — a Cargo feature decides which `secret-vault` source code exists in the
  binary (ADR-0001);
- **runtime** — `secrets.provider` selects which compiled source is active.

| `secrets.provider` | Feature | Backing `secret-vault` source | Auth / inputs |
|---|---|---|---|
| `env` (default) | base | `InsecureEnvSource` | process environment; development/local only |
| `files` | base | `FilesSource` | files under `secrets.files.root-path` (default `.`, relative paths resolved against `Config::dir()`) |
| `aws` | `secrets-aws` | `AwsSecretManagerSource` | `secrets.aws.account-id`, optional `region`; SDK env/shared config/IMDS credentials |
| `gcp` | `secrets-gcp` | `GcpSecretManagerSource` | `secrets.gcp.project-id`; `gcloud-sdk` default auth |
| `azure` | `secrets-azure` | `AzureKeyVaultSource` | `secrets.azure.vault-url` + application-supplied `TokenCredential` (programmatic manager) |
| `vault` | `secrets-vault` | `HashiCorpVaultSource` | `VAULT_ADDR`, `VAULT_TOKEN`, `VAULT_NAMESPACE`, `VAULT_CACERT`, `VAULT_CLIENT_TIMEOUT`; optional mount |

A provider whose Cargo feature is not compiled in, or a requested encryption mode whose
feature is absent, is a startup `ContextError::Config` naming the missing feature. It is
never a silent downgrade to env or plaintext.

Memory encryption is `secrets.encryption: none` (default) or `aead` (requires the
`secrets-memory-encryption` feature, which enables `secret-vault/rustcrypto`). With
`aead`, secret-vault encrypts values with AES-256-GCM under a per-process key generated at
vault construction; this protects against casual in-memory inspection and copies, not a
compromised process. KMS envelope encryption is a follow-up.

Secrets are decoded as UTF-8 into `SecretString`; a non-UTF-8 value fails with
`SecretError::NotUtf8` rather than being lossily converted. Binary secrets (`SecretBytes`)
are a follow-up.

---

## 7. Auto-configuration and dependency injection

`rust-boot-autoconfigure/src/secrets.rs` (feature `secrets`) registers a module:

- name: `rust-boot:autoconfigure:secrets`
- `provides` / `backs_off_if_present`: `[condition::<dyn SecretManager + Send + Sync>()]`
- `requires`: `[]`
- `features`: `["secrets"]`
- `order`: `50` (before cache `150` and http-client `200`)
- register step: bind `SecretsConfig` from `&Config`, validate selected provider/encryption
  against compiled features, build `SecretVaultManager`, call
  `builder.add_dyn::<dyn SecretManager + Send + Sync>(Arc::new(manager))`

An application-registered manager always wins:

```rust
let ctx = AppContext::builder()
    .config(config)
    .register_dyn::<dyn SecretManager + Send + Sync>(Arc::new(MySecretManager))
    .build()?;
```

The module sees the `TypeId` in the known set and backs off, exactly like
`CacheManager` (ADR-0028 normative rule 2) and `BootHttpClient`.

`SecretVaultLifecycle` is a `#[component(lifecycle)]` provided by `rust-boot-secrets`. It
depends only on `Arc<dyn SecretManager + Send + Sync>`; its `start` calls `warm_up()` then
`start_auto_refresh()`, and its `stop` calls `stop_auto_refresh()`. Because lazy `get`
initialization exists, a component whose `Lifecycle::start` runs before
`SecretVaultLifecycle::start` still resolves secrets correctly when it calls `require`.

The umbrella exposes the feature group and hidden link anchor:

```toml
secrets = ["dep:rust-boot-secrets", "rust-boot-autoconfigure/secrets"]
secrets-aws = ["secrets", "rust-boot-autoconfigure/secrets-aws"]
secrets-gcp = ["secrets", "rust-boot-autoconfigure/secrets-gcp"]
secrets-azure = ["secrets", "rust-boot-autoconfigure/secrets-azure"]
secrets-vault = ["secrets", "rust-boot-autoconfigure/secrets-vault"]
secrets-memory-encryption = ["secrets", "rust-boot-autoconfigure/secrets-memory-encryption"]
```

---

## 8. Failure, rotation, and redaction semantics

| Situation | Behavior |
|---|---|
| Required secret absent (`required: true`, the default) | `require` returns `SecretError::NotFound`; `get` returns `Ok(None)` only when the reference is optional. `secret-vault`'s `DataNotFoundError` maps to `SecretError::NotFound` when resolving a specific reference (`get`/`require`); a refresh failure outside a specific lookup surfaces as `SecretError::Vault`. Never a fallback value. |
| Optional secret absent (`required: false`) | `get` returns `Ok(None)`; `require` returns `SecretError::NotFound`. |
| Provider/encryption feature not compiled | `ContextError::Config` during `ContextBuilder::build`, naming the feature. |
| Malformed `secrets.*` section | `ContextError::Config` (strict config binding, ADR-0014). |
| Remote source unreachable during `AppContext::start` | `SecretVaultLifecycle::start` fails, `AppContext::start` rolls back already-started lifecycle hooks and returns `ContextError::StartFailed`. |
| Remote source unreachable on a `get`/`require` after lazy init failure | `SecretError::Vault`, propagated to the caller; the failed initializer is not cached as success and the next call retries. |
| Background refresh failure | Warn log with secret name/ref only; existing cached values stay in the vault; the task continues on the next tick. |
| Value is not UTF-8 | `SecretError::NotUtf8`; no lossy conversion. |
| Rotation | The refresher replaces the in-memory value; the next `get`/`require` returns the new `SecretString` snapshot. Already-held `SecretString` values do not mutate. |
| Shutdown | `stop_auto_refresh` signals and awaits the refresher; `secret-vault` drops the store and zeroizes values on process teardown. |

Redaction invariants:

- `SecretString` redacts `Debug`/`Display` and does not implement `Serialize` (ADR-0013).
- `SecretRef` and `SecretsConfig` contain only locators/settings; their `Debug` is safe.
- Logs and errors use secret names/refs, never values. The `rust_boot::secrets` tracing
  target is used for framework logs.
- `/actuator/env` sees only config refs (and redacts `secrets.*`, `password`, `secret`
  shaped keys by its existing heuristic); `/actuator/components` sees the lifecycle
  component descriptor only.

---

## 9. Testing strategy and test seams

- **Config binding** — `SecretRef` string/mapping forms and flags, strict `secrets.*`
  schema, defaults, missing provider feature producing `ContextError::Config`.
- **Manager** — lazy initialization, `get`/`require` miss and hit, optional vs required,
  dynamic ref registration, `refresh`, non-UTF-8 error, and value redaction in `Debug`.
- **Adapter** — a `secret-vault` `MockSecretsSource` (public in `secret_vault`) drives the
  default manager with no network; `InsecureEnvSource` and a temporary `FilesSource`
  directory cover the base providers; the AEAD path is covered under
  `secrets-memory-encryption`.
- **Lifecycle/rotation** — `SecretVaultLifecycle::start` warms up and starts a short
  interval refresher; update the mock source, wait for a tick, assert `require` returns the
  new value; `stop` joins the task. No live cloud service is used in CI.
- **Auto-configuration** — default registers `dyn SecretManager`; app `register_dyn`
  backs off; umbrella/autoconfigure feature matrix checks in `ci.sh` (same pattern as
  `cache`).
- **Test harness** — `TestApp::new()` (isolated config, no files/env) still constructs an
  env-backed manager with no refs and performs no I/O; `TestApp::replace_dyn::<dyn
  SecretManager + Send + Sync>(…)` substitutes a deterministic in-memory manager.
- **No-leak tests** — assert that `format!("{:?}", secret)` does not contain the value and
  that errors from missing/non-UTF8 cases contain only the secret name.

---

## 10. Spring Boot mapping

| Spring / Spring Cloud | rust-boot | Notes |
|---|---|---|
| `spring.config.import=configtree:` / mounted secret files | `secrets.provider=files` (`FilesSource`) | files under `secrets.files.root-path` |
| OS/container environment secret | `secrets.provider=env` (`InsecureEnvSource`) | default; development only |
| Spring Cloud AWS Secrets Manager / GCP / Azure / Vault config integrations | `secret-vault` sources behind provider features | via `rust-boot-secrets` feature aliases |
| `SecretManager` / `Environment.getProperty` for sensitive keys | `SecretManager::get` / `require` + `SecretRef` | async, explicit, returns `SecretString` |
| `@Value("${db.password}")` bound at construction | `SecretRef` config field + async resolve at use time | no resolved `SecretString` field in `#[config]` in v1 |
| `@ConfigurationProperties` | `#[config(prefix = "…")]` with `SecretRef` fields | existing macro unchanged |
| `spring.cloud.vault.*` / provider auto-config | `secrets.*` + `AutoConfigureModuleDescriptor` `secrets` | backs off on application manager |
| `@ConditionalOnMissingBean(SecretManager)` | `backs_off_if_present` on `dyn SecretManager` | ADR-0008/0019 identity |
| `@RefreshScope` | background refresh + re-fetch from `SecretManager` | beans are not replaced; snapshots don't mutate |
| Actuator `/actuator/env` sanitization | structural: secrets never enter `Config`; actuator unchanged | plus existing key-pattern redaction |
| Spring `SecretManager` (Spring Cloud Config) / Vault KV | `secret-vault` stores and sources | no custom provider code |

---

## 11. Open questions and follow-ups

1. **`#[secret_ref]` field attribute** — could be added only with an async pre-build phase
   (or a deferred resolution layer); not needed for v1.
2. **Binary secrets** — `SecretBytes`/`SecretVec<u8>` for binary AWS Secrets Manager values.
3. **KMS envelope encryption** — optional `secret-vault` features for AWS KMS, GCP KMS,
   Azure KMS and HashiCorp Vault Transit.
4. **Azure config UX** — optional `azure_identity` credential helper is currently left to
   application code; v1 supports Azure through the programmatic `TokenCredential`.
5. **Actuator visibility** — a `/actuator/secrets` metadata view (names/refs only) or a
   health indicator for refresh failures; deliberately not in v1.
6. **Multi-source namespaces in config** — `secret-vault` supports
   `MultipleSecretsSources`; v1 selects one active source (custom managers can use the
   secret-vault builder directly if they need multiple).
7. **`Refreshable<T>` for non-secret configuration** — issue #4's broader rotation idea
   remains open for ordinary config; secrets solve rotation through re-fetching from
   `SecretManager`.
