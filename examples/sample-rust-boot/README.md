# ACME Sample (rust-boot) — React + Keycloak OIDC, JWT relay and mTLS

The rust-boot port of the `sample-spring-boot` reference: same UI, same
Keycloak realm, same downstream mocks, same API contract and roles — with the
Spring Boot backend replaced by a rust-boot application.

- **React** SPA with **OIDC authorization-code + PKCE** login (`keycloak-js`)
- **rust-boot** backend validating JWTs against the **Keycloak JWKS endpoint**
  (`JwtAuthenticator` from `rust-boot-security`)
- **`#[pre_authorize]`** checks on controller routes **and** independent role
  checks in the service layer
- **CRUD** on a file-backed **SQLite** database through **SeaORM**
- Two downstream REST mocks called by the backend:
  - **downstream-jwt** — plain HTTP, authenticates the relayed `Authorization: Bearer` JWT
  - **downstream-mtls** — HTTPS with **mutual TLS** (client certificate) **and** the relayed JWT
- **Kafka analytics events** (ADR-0031): every Downstream A/B call publishes one JSON event
  `{ user_id, downstream_url }` to the topic `downstream-call-events` (configurable), and
  an in-app consumer on the same topic logs `analytic event received` with the user id and
  downstream URL
- Everything wired with **Docker Compose** (including a single-node KRaft Kafka broker)

```
┌────────────┐   OIDC (auth code + PKCE)   ┌──────────────┐
│  React     │ ──────────────────────────► │  Keycloak    │
│  :3000     │ ◄────────────────────────── │  :8081       │
└─────┬──────┘        access JWT            │  JWKS        │
      │  Authorization: Bearer <JWT>       └──────▲───────┘
      ▼                                          │ JWKS (signature validation)
┌─────────────────────────┐                      │
│ rust-boot backend       │──────────────────────┘
│ :8085 → :8080           │
│  - #[pre_authorize]     │   ① HTTP + Bearer JWT relay     ┌──────────────────┐
│  - service role checks  │ ──────────────────────────────► │ downstream-jwt   │
│  - SQLite CRUD (SeaORM) │                                 │ :8082 (internal) │
│  - JWT decoder (JWKS)   │   ② mTLS + Bearer JWT relay     └──────────────────┘
│                         │ ──────────────────────────────► ┌──────────────────┐
└─────────────────────────┘   client cert signed by demo CA │ downstream-mtls  │
                                                            │ :8443            │
                                                            └──────────────────┘
```

## Quick start

Prerequisites: Docker (with Compose). Nothing else needs to be installed.

```bash
docker compose up -d --build
```

Wait until `acme-rust-backend` is healthy (the first build compiles the
workspace, so give it a few minutes). Then:

| URL | Description |
| --- | --- |
| http://localhost:3000 | React UI (redirects to Keycloak login) |
| http://localhost:8081 | Keycloak (admin console: `admin` / `admin`) |
| http://localhost:8085 | Backend API (direct access, e.g. Postman/curl) |
| http://localhost:8082 | downstream-jwt mock (direct) |
| https://localhost:8443 | downstream-mtls mock (direct, requires client cert) |
| localhost:9092 | Kafka broker exposed to the host (the backend uses `kafka:29092`) |

### Demo users

| User | Password | Realm roles |
| --- | --- | --- |
| `demo` | `demo` | `acme-user` |
| `admin` | `admin` | `acme-user`, `acme-admin` |

Sign in as `demo` to see a **403** when deleting an item (admin role required),
then as `admin` to delete.

## What happens on each request

1. The browser gets an access token from Keycloak (`http://localhost:8081/realms/acme`, client `acme-web`, PKCE).
2. Every `/api/**` call uses `Authorization: Bearer <token>`.
3. `require_authenticated` runs `KeycloakAuthenticator`, which asks rust-boot's
   `JwtAuthenticator` to verify the token **signature against the JWKS endpoint**
   (`/realms/acme/protocol/openid-connect/certs`), the expiry, and the `iss` claim.
   It then binds the token to this service: `azp` must be `acme-web` and `typ`
   must be `Bearer` (an ID token is rejected). `aud` is not used for binding
   because Keycloak access tokens commonly carry `aud: account`.
4. Keycloak realm roles (`realm_access.roles`) are mapped to the `Principal`'s roles.
5. `#[pre_authorize]` on the controller route decides whether the call may proceed,
   and the service method re-checks the same grant.
6. For downstream calls, the framework propagator injects the ambient request
   context into the outbound request: correlation id, W3C trace context, and
   whitelisted attributes. The caller's bearer is one more propagated value,
   relayed only when `context.propagation.authorization` allows the host.
7. Both mocks re-validate the JWT against the same JWKS endpoint; the mTLS mock
   additionally requires the client certificate.
8. After the downstream call, the service publishes one Kafka event
   `{ "user_id": "<Principal::subject()>", "downstream_url": "<full URL>" }` to
   `app.analytics.topic` (default `downstream-call-events`). The in-app Kafka consumer
   subscribed to the same topic prints:
   `analytic event received user_id=… downstream_url=…` in the backend log
   (`docker compose logs -f backend`). A Kafka outage is logged and never fails the
   downstream response.

### Security checks in this codebase

| Layer | File | Check |
| --- | --- | --- |
| Router | `lib.rs` (`app_router`) | every `/api/**` route authenticated (`require_authenticated`) |
| Controller methods | `controllers.rs` | `#[pre_authorize("isAuthenticated()")]`, `hasAnyRole('acme-user','acme-admin')`, delete `hasRole('acme-admin')` |
| Service methods | `service.rs` | same role checks, independently enforced on the `Principal` |
| JWT validation | `auth.rs` | JWKS signature + `exp`/`nbf` + issuer via `JwtAuthenticator`, then `azp`/`typ` token binding |
| JWT relay | `service.rs` + `http-client` | the framework propagator injects correlation/trace/whitelisted attributes; the bearer only when `context.propagation.authorization` allows the host |
| mTLS | `lib.rs` + `http-client` + `rust-boot-secrets` | client cert/key paths and CA path are read from `secrets/*` through the FileSource (`secrets.provider: files`) and applied to `downstream-mtls` before the registry is built |

## API

All endpoints except the actuator require a bearer token.

| Method | Path | Role |
| --- | --- | --- |
| GET | `/api/me` | authenticated |
| GET | `/api/items` | `acme-user` / `acme-admin` |
| GET | `/api/items/{id}` | `acme-user` / `acme-admin` |
| POST | `/api/items` | `acme-user` / `acme-admin` |
| PUT | `/api/items/{id}` | `acme-user` / `acme-admin` |
| DELETE | `/api/items/{id}` | `acme-admin` |
| GET | `/api/downstream/jwt/messages` | `acme-user` / `acme-admin` |
| GET | `/api/downstream/mtls/messages` | `acme-user` / `acme-admin` |
| GET | `/actuator/health` | public |
| GET | `/actuator/info` | public |

Errors use rust-boot's RFC 7807 `application/problem+json` shape (Spring's
`GlobalExceptionHandler` analogue): 400 validation, 401 unauthenticated,
403 forbidden, 404 not found, 502 downstream failure.

### Manual verification with curl

```bash
# 1. get a token (password grant is enabled for the demo client only)
TOKEN=$(curl -s -X POST http://localhost:8081/realms/acme/protocol/openid-connect/token \
  -d 'grant_type=password' -d 'client_id=acme-web' \
  -d 'username=admin' -d 'password=admin' | jq -r .access_token)

# 2. identity + roles
curl -s http://localhost:8085/api/me -H "Authorization: Bearer $TOKEN" | jq

# 3. CRUD
curl -s http://localhost:8085/api/items -H "Authorization: Bearer $TOKEN" | jq
curl -s -X POST http://localhost:8085/api/items \
  -H "Authorization: Bearer $TOKEN" -H 'Content-Type: application/json' \
  -d '{"name":"New item","description":"from curl","quantity":1}' | jq

# 4. downstream with JWT relay
curl -s http://localhost:8085/api/downstream/jwt/messages -H "Authorization: Bearer $TOKEN" | jq

# 5. downstream with mTLS + JWT relay
curl -s http://localhost:8085/api/downstream/mtls/messages -H "Authorization: Bearer $TOKEN" | jq

# 6. mTLS is really enforced: without a client certificate
curl -k https://localhost:8443/api/messages -H "Authorization: Bearer $TOKEN"
# -> {"error":"client certificate required", ...}

# 7. ...and works when presenting the backend's client certificate
curl -k https://localhost:8443/api/messages \
  --cert certs/client.crt --key certs/client.key \
  -H "Authorization: Bearer $TOKEN" | jq
```

## Running the pieces locally (without Docker)

```bash
# 0. from the rust-boot workspace root
cargo build -p sample-rust-boot

# 0b. Kafka on localhost:9092 (application.yml's default broker)
docker compose up -d kafka

# 1. Keycloak
docker run --rm -p 8081:8080 -e KC_BOOTSTRAP_ADMIN_USERNAME=admin \
  -e KC_BOOTSTRAP_ADMIN_PASSWORD=admin \
  -v "$PWD/keycloak/realm-export.json:/opt/keycloak/data/import/realm-export.json:ro" \
  quay.io/keycloak/keycloak:26.0 start-dev --import-realm

# 2. Backend (reads examples/sample-rust-boot/application.yml)
cargo run -p sample-rust-boot
# defaults point at localhost Keycloak (8081), downstream-jwt (8082),
# downstream-mtls (8443) and ./certs

# 3. Mocks (from examples/sample-rust-boot)
(cd downstream/jwt-service && PORT=8082 ISSUER=http://localhost:8081/realms/acme \
  JWKS_URL=http://localhost:8081/realms/acme/protocol/openid-connect/certs node server.js)

(cd downstream/mtls-service && PORT=8443 ISSUER=http://localhost:8081/realms/acme \
  JWKS_URL=http://localhost:8081/realms/acme/protocol/openid-connect/certs \
  TLS_KEY=../../certs/downstream-mtls.key TLS_CERT=../../certs/downstream-mtls.crt \
  TLS_CA=../../certs/ca.crt node server.js)

# 4. Frontend (http://localhost:5173, proxies /api to localhost:8080)
(cd frontend && npm install && npm run dev)
```

## Tests

```bash
cargo test -p sample-rust-boot
```

With Kafka running on `localhost:9092` (e.g. `docker compose up -d kafka`), the
opt-in round-trip test drives both the publisher and the in-app consumer, including
the two HTTP downstream endpoints:

```bash
RUST_BOOT_MESSAGING_IT=1 cargo test -p sample-rust-boot \
  --test analytics_kafka -- --nocapture
```

`tests/app.rs` drives the real router in-process through `rust-boot-test`
(no socket, no Keycloak): 401 without a token, 403 without a realm role, a
`acme-user` can list/create but not delete, a `acme-admin` can delete, payload
validation → 400, unknown item → 404, `/api/me` claim mapping, the
service-layer check rejecting a non-admin delete on its own, and the public
actuator health endpoint reporting the SQLite probe.

## Certificates

`certs/generate-certs.sh` creates a throw-away PKI:

| File | Purpose |
| --- | --- |
| `ca.crt` / `ca.key` | local demo CA |
| `downstream-mtls.crt` / `.key` | server certificate (SAN: `downstream-mtls`, `localhost`, `127.0.0.1`) |
| `client.crt` / `client.key` | mTLS client certificate (CN `acme-backend`) |
| `client-keystore.p12` | PKCS#12 bundle (the Spring sample's client identity; rust-boot reads the PEM pair above) |

The generated files are committed so the sample starts without extra steps;
regenerate them with `./certs/generate-certs.sh` if you prefer. **Never use
these certificates outside this demo.**

## Configuration

`application.yml` holds the defaults; every key is overridable through the
framework's env prefix with `__` nesting (`RUST_BOOT_APP__SECURITY__ISSUER=…`).
The `http-client` section is the exception: its prefix is hyphenated, which an
env var cannot address, so compose overrides it with CLI arguments
(`--http-client.clients.<name>.<key>=…`).
The mTLS TLS material paths (`client-cert`, `client-key`, `ca-cert`) are written as
secret references under `http-client.clients.downstream-mtls`:
```yaml
client-cert:
  secret-ref: client-cert
client-key:
  secret-ref: client-key
ca-cert:
  secret-ref: ca-cert
```
`rust-boot-secrets` reads the values from `secrets/*` through the FileSource
(`secrets.provider: files`, `secrets.files.root-path: secrets`).
`resolve_tls_secret_refs` resolves those references and `build_named_clients` applies
the resolved paths in `src/lib.rs` before the named-client registry is registered
(which makes the `http-client-named` auto-configuration back off).

| Variable | Default (compose) | Meaning |
| --- | --- | --- |
| `RUST_BOOT_APP__SECURITY__ISSUER` | `http://localhost:8081/realms/acme` | expected `iss` claim |
| `RUST_BOOT_APP__SECURITY__JWK_SET_URI` | `http://keycloak:8080/realms/...` | JWKS endpoint used for signature validation |
| `RUST_BOOT_APP__SECURITY__AUTHORIZED_PARTY` | `acme-web` | expected `azp` (client the token was issued to) |
| `RUST_BOOT_APP__SECURITY__TOKEN_TYPE` | `Bearer` | expected `typ`; rejects ID tokens |
| `--http-client.clients.downstream-jwt.base-url` (CLI) | `http://downstream-jwt:8081` | JWT-only downstream |
| `--http-client.clients.downstream-mtls.base-url` (CLI) | `https://downstream-mtls:8443` | mTLS downstream |
| `secrets/client-cert` (FileSource) | `certs/client.crt` | client certificate path resolved by `SecretManager` |
| `secrets/client-key` (FileSource) | `certs/client.key` | client private-key path resolved by `SecretManager` |
| `secrets/ca-cert` (FileSource) | `certs/ca.crt` | trust-anchor path resolved by `SecretManager` |
| `RUST_BOOT_APP__DATABASE__URL` | `sqlite:///data/acme.db?mode=rwc` | SQLite location (named volume `acme-rust-data`) |
| `RUST_BOOT_DATA__MIGRATE_ON_START` | `true` | run the SeaORM migration at startup |
| `RUST_BOOT_CONTEXT__PROPAGATION__CORRELATION__ENABLED` | `true` | propagate the correlation id to downstreams |
| `RUST_BOOT_CONTEXT__PROPAGATION__TRACING__ENABLED` | `true` | propagate W3C `traceparent` |
| `RUST_BOOT_CONTEXT__PROPAGATION__HEADERS` | `[]` | extra attribute keys to propagate (whitelist) |
| `RUST_BOOT_CONTEXT__PROPAGATION__AUTHORIZATION__ENABLED` | `true` | master switch for relaying the bearer to downstreams |
| `RUST_BOOT_CONTEXT__PROPAGATION__AUTHORIZATION__ALLOWED_HOSTS` | `downstream-jwt,downstream-mtls,localhost,127.0.0.1` | exact downstream hosts that may receive the token |
| `RUST_BOOT_MESSAGING__KAFKA__BROKERS` | `[kafka:29092]` (compose) / `["localhost:9092"]` (application.yml) | Kafka bootstrap brokers (the env value is parsed as a YAML/figment list) |
| `app.analytics.enabled` | `true` | enables publishing and the in-app consumer |
| `app.analytics.topic` | `downstream-call-events` | topic for `{ user_id, downstream_url }` events |

Note the intentional split: the browser reaches Keycloak at `http://localhost:8081`
(that is the token issuer), while the backend container fetches JWKS over the
Docker network (`http://keycloak:8080/...`). Signature and issuer are still both
verified.

## Native dependencies when building on another machine

The sample builds no broker client by default. If you enable a messaging broker feature,
Cargo cannot install the required system packages for you — the build/runtime host needs
them. The repository's own environments install them in
`.github/workflows/ci.yml` and `examples/sample-rust-boot/Dockerfile`.

| What you enable | System requirement |
|---|---|
| `rust-boot-messaging` default, or `rust-boot-framework` feature `messaging` only | **None.** No broker native dependency. `testcontainers` is only a dev-dependency for this repository's integration tests (`integration-tests` feature), not part of a library consumer's normal build. |
| Kafka / Confluent (`messaging-kafka`, `messaging-confluent-kafka`) | **Build host:** `libsasl2-dev` + `pkg-config` on Debian/Ubuntu (`cyrus-sasl-devel` on RHEL/Fedora), plus a C compiler, `make` and `perl` for `rdkafka-sys`/`openssl-src` (`ssl-vendored`). The `sasl` feature is always enabled, so this is needed even if you do not use SASL credentials. **Runtime:** `libsasl2-2` and `libsasl2-modules` on Debian/Ubuntu, because `sasl2-sys` links dynamically to `libsasl2`. |
| `messaging-kafka-schema-registry` | No extra native dependency (`schema_registry_converter` uses rustls). |
| RabbitMQ (`messaging-rabbitmq`) | **None.** Pure-Rust `lapin` with rustls. |
| AMQP 1.0 / ActiveMQ (`messaging-amqp`, `messaging-activemq`) | **None.** Pure-Rust `fe2o3-amqp` with rustls. |
| Pulsar (`messaging-pulsar`) | **Build host:** `cmake` and a C++ build toolchain, because the `pulsar` adapter enables `protobuf-src` (it builds `protoc` itself). **Runtime:** none. |
| IBM MQ (`messaging-ibm-mq`) | **Build host:** none (`mqi` uses `dlopen2`). **Runtime:** the IBM MQ client library must be installed and discoverable via `MQ_HOME` / `LD_LIBRARY_PATH` (Linux) or `DYLD_LIBRARY_PATH` (macOS). |

The workspace MSRV is **Rust 1.99** (`[workspace.package] rust-version` in the root
`Cargo.toml`), independent of the native packages above.

### Example install commands

```sh
# Debian/Ubuntu build host (Kafka + Pulsar)
sudo apt-get update && sudo apt-get install -y \
  cmake g++ libssl-dev libsasl2-dev pkg-config

# Debian/Ubuntu runtime image for a Kafka app
sudo apt-get install -y libsasl2-2 libsasl2-modules

# RHEL/Fedora build host (Kafka)
sudo dnf install cyrus-sasl-devel pkgconf-pkg-config
```

For IBM MQ, install the IBM MQ client toolkit and set `MQ_HOME` plus
`LD_LIBRARY_PATH=$MQ_HOME/lib64` on Linux (or `DYLD_LIBRARY_PATH` on macOS) before
starting the application.

Possible future reductions of this setup (not implemented yet): splitting Kafka into
`kafka` and `kafka-sasl`, enabling `sasl2-sys`'s `vendored` feature to avoid the system
Cyrus SASL library, or making Pulsar's `protobuf-src` opt-in instead of requiring `cmake`.

## Project structure

```
.
├── docker-compose.yml
├── Dockerfile                  # backend image (build context: workspace root)
├── application.yml             # backend config (incl. secrets.provider: files)
├── secrets/                    # FileSource values for the mTLS secret-ref locators
│   ├── client-cert             # certs/client.crt
│   ├── client-key              # certs/client.key
│   └── ca-cert                 # certs/ca.crt
├── certs/                      # demo PKI + generate-certs.sh
├── keycloak/realm-export.json   # realm acme: users, roles, public PKCE client
├── src/                        # rust-boot backend
│   ├── lib.rs                  # config + graph builder + router composition
│   ├── main.rs                 # process boundary: observability, seed, serve
│   ├── config.rs               # #[config] AppConfig
│   ├── auth.rs                 # Keycloak roles → Principal over JwtAuthenticator
│   ├── analytics.rs            # Kafka publisher + in-app "analytic event received" consumer
│   ├── controllers.rs          # #[controller] + #[pre_authorize] routes
│   ├── service.rs              # service-layer authorization + business logic
│   ├── dto.rs                  # validated request/response types
│   ├── model.rs                # SeaORM entity + migration
│   ├── health.rs               # actuator health indicators
│   └── bootstrap.rs            # startup-migration lifecycle hook
├── tests/app.rs                # in-process router regression tests
├── tests/analytics.rs         # Kafka/analytics config contract tests
├── tests/analytics_kafka.rs    # opt-in real-Kafka publisher/consumer test
├── downstream/
│   ├── jwt-service/            # plain HTTP mock, JWKS-validated bearer token
│   └── mtls-service/           # HTTPS mock requiring a client certificate + JWT
└── frontend/                   # React 19 + Vite + keycloak-js, served by nginx
```

## Troubleshooting

- **Port 8080/3000/8081 already in use** — change the host side of the mapping in
  `docker-compose.yml` (the backend is published on `8085` in this sample for that reason).
- **UI loops back to login** — make sure Keycloak is fully started (`docker compose logs -f keycloak`,
  look for `Realm 'acme' imported`) and that the redirect URI `http://localhost:3000/*` is registered
  (it is, via the realm import).
- **`downstream-mtls call failed`** — regenerate missing certificates and restart the backend:
  `./certs/generate-certs.sh && docker compose restart backend`.
- **Keycloak import error on a previously started volume** — `docker compose down` then `up -d`
  re-imports the realm.
