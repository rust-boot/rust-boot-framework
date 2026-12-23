# 0027. Named downstream clients own base URL and TLS material

- **Status:** accepted
- **Date:** 2026-12-23
- **Builds on:** ADR-0026 (named clients + transport settings), ADR-0025 (incoming deadline), ADR-0006/0012 (propagation policy), ADR-0008 (TypeId-only DI), ADR-0014 (fail-fast startup).
- **Amends:** ADR-0026 §4's "TLS is never config-exposed" for **named clients**: certificate/key/CA **file paths** may be configured. Inline PEM, danger flags, proxies and default headers remain forbidden.

## Context

ADR-0026 shipped named clients carrying only transport attributes. The sample app still hand-wrote `examples/sample-rust-boot/src/downstream.rs`: a `Downstreams` wrapper that built two raw reqwest clients, injected the request context by hand (`DefaultPropagator` + `HeaderMapCarrier`), and duplicated the host-gating logic for the bearer. mTLS forced it: `reqwest::Identity` was only reachable from code.

That shape has three costs:
1. every app that needs a downstream repeats the propagation plumbing (and can get it wrong);
2. timeouts live in two places (framework config for `BootHttpClient`, hand-coded values for raw clients);
3. the app owns connection setup the framework exists to own.

The sample already kept *certificate paths* in `application.yml` (`app.downstream.mtls.client_cert`, …), so path-based TLS materials in config were already an accepted practice there. What was missing was the framework reading them.

A second problem surfaced with paths: the framework's TLS loader runs from the process cwd, while the sample's config file sits beside the crate (or at `APP_CONFIG_DIR` in Docker). `certs/client.crt` must mean "beside application.yml", not "wherever the shell happened to be".

## Decision

### 1. A named client is a complete downstream descriptor

```yaml
http-client:
  # Defaults inherited by every client (legacy flat keys still bind, but
  # `settings:` wins per field).
  settings:
    timeout-ms: 5000
    connect-timeout-ms: 1000
  clients:
    downstream-jwt:
      base-url: "http://localhost:8082"
      settings:
        timeout-ms: 10000
        tcp-keepalive-ms: 60000
    downstream-mtls:
      base-url: "https://localhost:8443"
      client-cert: "certs/client.crt"
      client-key: "certs/client.key"
      ca-cert: "certs/ca.crt"
      settings:
        timeout-ms: 15000
        connect-timeout-ms: 5000
```

- `base-url`, `client-cert`, `client-key`, `ca-cert`, and the nested `settings` are all fields of one `http-client.clients.<name>` entry (`NamedClientConfig`).
- Top-level defaults live under `http-client.settings` (canonical) or the older flat spelling (`http-client.timeout-ms`); the nested block wins per field.
- `settings` inherits per field from those defaults (ADR-0026 §2 unchanged).

### 2. The registry hands out a usable handle, not a bare client

```rust
let clients = ctx.get::<HttpClients>()?;
let mtls = clients.get("downstream-mtls")?;
let response = mtls.get("/api/messages").send().await?;   // propagation automatic
```

`HttpClients` still holds one map (TypeId DI has no qualifiers, ADR-0008), but each value is `HttpClient { base_url, BootHttpClient }` with `get/post/put/patch/delete/head(path)`. Relative paths are joined to the base URL (single slash); absolute URLs pass through unchanged.

`Outbound::send` applies the same propagation pipeline as before, so app code no longer touches `DefaultPropagator` or `HeaderMapCarrier` for downstream calls.

### 3. TLS material is file paths, parsed at startup

- The framework reads the files and builds the identity/trust anchor before the context is assembled; a missing file, unreadable file, or invalid PEM is a startup `ContextError::Config` naming the path.
- `client-cert` and `client-key` must be set together; `ca-cert` is independent.
- Error messages carry paths and parse errors, never key bytes.
- Setting an identity selects the rustls backend (the identity is a rustls type).

### 4. What config still cannot do

Never configurable (the ADR-0026 red line stays): inline PEM or any secret *value*, `danger-accept-invalid-certs`/hostnames, TLS version bounds, TLS backend choice, proxies/credentials, default headers, cookie stores. Only paths to operator-provided files.

### 5. Relative paths resolve beside the configuration file

`rust-boot-core::Config` now retains the directory its file sources were loaded from:

```rust
let server = config.dir();   // PathBuf, "." by default
```

TLS path resolution: absolute → used as-is; relative → `config.dir().join(path)`. A packaged app therefore works from any cwd, and Docker (which passes absolute `/certs/...` paths) is unaffected.

## Alternatives considered

- **Keep TLS programmatic and hand-write a client (the previous sample).** Rejected: it re-implements propagation and splits timeout configuration, for every app with mTLS.
- **`apply_to_reqwest` on `HttpClientSettings` (tried first).** Rejected: it kept the raw-reqwest wrapper and the manual propagation; the framework client should be the unit of configuration.
- **Newtype per downstream** (`PaymentsClient`) instead of a registry. Rejected: names come from runtime config; newtypes need codegen (ADR-0008/0026).
- **Inline PEM in YAML.** Rejected outright: config values are logged, snapshotted by `/actuator/env`, and committed by accident.
- **Resolve relative paths against the process cwd.** Rejected: it silently depends on how the app was launched; the config file's directory is the only stable anchor.

## Consequences

**Easier:**
- One downstream declaration per system; app code is `clients.get(name)` + a path.
- Timeouts, TLS and base URLs live in one config section with inheritance.
- The propagation policy applies identically to every downstream with no app plumbing.

**Harder / trade-offs:**
- A private key file path enters config (the key itself stays on disk; `/actuator/env` shows a path, not material).
- Startup now depends on the referenced files existing and parsing.
- Env overrides for this section need CLI args or a config file: a hyphenated prefix (`http-client`) cannot be addressed by `RUST_BOOT_*` env vars (recorded config gap). Docker compose passes them as `--http-client.…=…` arguments.
- `HttpClients::get(name)` is a string lookup: a typo is a runtime `None`, not a compile error; apps should resolve names once at startup.

**Normative rules (do not regress):**
1. Config may reference TLS files but never contain TLS material or disable verification.
2. Cert and key are configured together; all TLS files are parsed at startup.
3. Relative config paths resolve against the config directory, absolute paths as-is.
4. Named clients remain one registry component; the default `BootHttpClient` stays separate.
5. Downstream calls go through `HttpClient`'s verb helpers so propagation is never bypassed.

## Related

- ADR-0026: named clients and the transport vocabulary (amended here for TLS paths).
- ADR-0025: incoming deadline; the downstream timeouts here are its budget.
- ADR-0008: why a registry, not qualifiers. ADR-0014: startup validation.
- LLD-07 §6, LLD-01 §5 (config directory), LLD-03 §10, HLD-04 §6.
