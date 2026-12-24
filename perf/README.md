# Performance & profiling harness for `examples/sample-rust-boot`

Black-box load with **k6**, CPU/memory/FD/thread sampling aimed at **only the
backend process** (never Keycloak or the downstream mocks), CPU profiling, and
leak detection with **DHAT**.

The backend runs **natively** in release mode so profilers can attach to one
PID; Keycloak and the two downstream mocks run in a **separate** Compose stack
(`perf/docker-compose.perf.yml`), leaving the sample's own
`examples/sample-rust-boot/docker-compose.yml` untouched.

```
┌─────────────────────────────┐
│ perf/docker-compose.perf.yml│
│  keycloak :8081            │  <-- token issuer + JWKS
│  downstream-jwt :8082      │
│  downstream-mtls :8443     │
└──────────────┬──────────────┘
               │ localhost
┌──────────────┴──────────────┐        ┌───────────────────────────┐
│ sample-rust-boot (native)   │ <───── │ k6 (perf/k6/*.js)        │
│ :8080  PID = $BACKEND_PID   │        └───────────────────────────┘
└──────────────┬──────────────┘
               │ sampled only for this PID
   monitor/sample_process.sh -> CSV (RSS, VSZ, CPU, threads, FDs)
   /actuator/metrics          -> Prometheus text (HTTP requests + latency)
   sample / xctrace / samply  -> CPU hotspots
   dhat (feature `dhat-heap`)  -> heap allocation / leak report
```

## Layout

```
perf/
├── docker-compose.perf.yml     # Keycloak + downstream mocks (backend optional via `container` profile)
├── run-matrix.sh               # scenario × concurrency ladder + sampling + summary
├── k6/
│   ├── lib/common.js            # config, token client, endpoint Trends, request helpers
│   ├── lib/workload.js         # CRUD cycle + mixed profile
│   ├── smoke.js                # pre-flight: hits every endpoint once, asserts all checks
│   ├── health.js               # S0: GET /actuator/health (no auth, SQLite ping)
│   ├── auth.js                 # S1: GET /api/me (JWT verify + middleware)
│   ├── read.js                 # S2+S3: GET /api/items, GET /api/items/{id}
│   ├── write.js                # S4: POST -> PUT -> DELETE per iteration
│   ├── downstream.js           # S5+S6: jwt / mtls / mix (DOWNSTREAM env)
│   ├── mixed.js                # S7: realistic weighted mix
│   └── soak.js                 # S8: mixed profile, 30m steady hold by default
├── monitor/
│   ├── sample_process.sh       # 1 Hz CSV for one PID: rss_mb,vsz_mb,cpu_pct,threads,fds
│   ├── sample_container.sh     # same idea via `docker stats` for the optional container profile
│   ├── scrape_actuator.sh      # one-shot /actuator/metrics + /actuator/health with a bearer
│   └── summarize.py            # k6.json + process.csv -> summary.md / summary.csv
└── results/                    # gitignored output of run-matrix.sh
```

## Prerequisites

```bash
brew install k6       # k6 v2.x
docker                  # Docker Desktop running
jq                       # used by run-matrix.sh to read the token
python3                  # used by summarize.py
# optional, nicer flame graphs:
# cargo install samply  (requires network + compile time)
```

Built-in macOS tools used for CPU profiling: `sample`, `xctrace`;
for memory: `vmmap`, `heap`, `leaks`.

## 1. Start the supporting services (separate compose stack)

From the repository root:

```bash
docker compose -f perf/docker-compose.perf.yml up -d --build
```

This starts only `keycloak` (`:8081`), `downstream-jwt` (`:8082`) and
`downstream-mtls` (`:8443`). The sample compose stack must not be running on
the same ports; stop it first if needed.

Wait until Keycloak answers (the mocks are fast):

```bash
until curl -sf -o /dev/null -X POST http://localhost:8081/realms/acme/protocol/openid-connect/token \
  -d grant_type=password -d client_id=acme-web -d username=admin -d password=admin; do sleep 2; done
echo "keycloak ready"
```

## 2. Build and start the backend natively

From the repository root:

```bash
# Release build with line tables so profilers show function names.
CARGO_PROFILE_RELEASE_DEBUG=line-tables-only cargo build --release -p sample-rust-boot

# Fresh SQLite DB (the process migrates + seeds 3 items on start).
rm -f examples/sample-rust-boot/acme.db

RUST_LOG=warn ./target/release/sample-rust-boot \
  > perf/results/backend-native.log 2>&1 &
echo $! > perf/results/backend-native.pid
cat perf/results/backend-native.pid
```

The binary reads `examples/sample-rust-boot/application.yml` by default
(relative paths are anchored at the sample crate), binds `0.0.0.0:8080`, and
connects to Keycloak/`localhost:8082`/`localhost:8443`. Verify:

```bash
curl -s http://localhost:8080/actuator/health
# {"status":"UP","components":{"alive":{"status":"UP",...},"db":{"status":"UP",...}}}
```

`run-matrix.sh` auto-detects the PID with
`pgrep -f 'target/release/sample-rust-boot'`; if you started it differently,
pass `BACKEND_PID=<pid>`.

## 3. Smoke test

```bash
k6 run perf/k6/smoke.js
```

All checks must pass (health, `/api/me`, list/get, create/update/delete,
JWT downstream, mTLS downstream). This also confirms the token flow and that
the seeded items exist.

## 4. Concurrency ladder (the main test)

`run-matrix.sh` runs one scenario at each requested VU level, warming up once
first, sampling only `BACKEND_PID` at 1 Hz, scraping `/actuator/metrics` at
the end of each stage, and writing a markdown + CSV summary.

```bash
# S0 / S1 / S2 / S3 read path at increasing concurrency
perf/run-matrix.sh health 1 10 25 50 100
perf/run-matrix.sh auth   1 10 25 50 100
perf/run-matrix.sh read   1 10 25 50 100

# Write path (POST -> PUT -> DELETE per iteration)
perf/run-matrix.sh write 1 10 25 50

# Downstream calls: jwt, mtls or mix
DOWNSTREAM=jwt  perf/run-matrix.sh downstream 1 10 25 50
DOWNSTREAM=mtls perf/run-matrix.sh downstream 1 10 25 50

# Realistic mixed profile
perf/run-matrix.sh mixed 1 10 25 50 100
```

Each invocation creates `perf/results/<UTC timestamp>-<scenario>/`:

```
<run>/
├── metadata.txt          # scenario, VUs, duration, git commit, k6 version, host
├── warmup.log
├── 1vu/
│   ├── k6.json           # k6 --summary-export
│   ├── k6.log             # full k6 console output
│   ├── process.csv       # 1 Hz: timestamp,pid,rss_mb,vsz_mb,cpu_pct,threads,fds
│   ├── actuator.prom     # backend's own Prometheus text after the stage
│   └── actuator.health
├── 10vu/
├── ...
├── summary.md            # table across stages + per-endpoint latency breakdown
└── summary.csv
```

Tune with environment variables:

| Variable | Default | Meaning |
| --- | --- | --- |
| `BASE_URL` | `http://localhost:8080` | backend URL (`8085` for container profile) |
| `KEYCLOAK_URL` | `http://localhost:8081` | token issuer |
| `BACKEND_PID` | auto `pgrep` | PID sampled by `sample_process.sh` |
| `DURATION` | `2m` | steady hold per VU stage |
| `RAMP` | `5s` | ramp-up per VU stage |
| `WARMUP` | `30s` | one warm-up run before the ladder (`SKIP_WARMUP=1` to skip) |
| `OUT_DIR` | `perf/results/<ts>-<scenario>` | results directory |
| `SAMPLE_INTERVAL` | `1` | sampler period in seconds |
| `SAMPLE_PROCESS` | `1` | set `0` to disable native PID sampling |
| `SETTLE` | `5` | pause between stages |
| `DOWNSTREAM` | `mix` | `jwt` / `mtls` / `mix` for `downstream.js` |

Re-run the summary at any time:

```bash
python3 perf/monitor/summarize.py perf/results/<run-dir>
```

### Reading `summary.md`

| Column | Meaning / how to use it |
| --- | --- |
| `Req/s`, `Requests` | k6-measured throughput (includes generator overhead on the same laptop — use for relative comparisons) |
| `Errors %` | `http_req_failed` rate (should be ~0 before the knee) |
| `Checks %` | k6 `check()` pass rate |
| `avg/p95/p99 ms` | `http_req_duration` for the whole stage; per-endpoint numbers are in the section below the table |
| `CPU avg %`, `CPU max %` | backend process CPU from `ps`, where 100 % = one full core. Sustained near `#cores` = CPU saturation |
| `RSS start/peak/end MB` | resident memory of only the backend PID |
| `RSS slope MB/min` | least-squares slope during the stage; the leak indicator |
| `Threads max`, `FDs max` | catches non-heap leaks (sockets, runtime tasks) |

What to look for:

- **Saturation knee**: the VU level where p95/p99 leave the flat region or
  `Errors %` rises. Compare `read` vs `write` vs `downstream` to see which
  subsystem saturates first.
- **CPU hotspots**: sustained high `CPU avg %` with low RPS = CPU-bound; attach
  a profiler (below) during a stage at ~60–80 % of the knee.
- **Memory leak**: sustained positive `RSS slope MB/min` (> ~1 MB/min over a
  long soak) plus rising `RSS end` across stages. Confirm with DHAT.
- **Non-memory leaks**: rising `FDs max` / `Threads max` across stages or during
  the soak.

The per-endpoint table (`items_list`, `items_get`, `items_create`,
`items_update`, `items_delete`, `downstream_jwt`, `downstream_mtls`, `me`,
`health`) shows which operation is slow and maps it to the controller/service
in `examples/sample-rust-boot/src/controllers.rs` and `service.rs`.

## 5. CPU hotspots and slow functions

Run a manual stage while profiling the backend PID (use `$BACKEND_PID` from
`perf/results/backend-native.pid`).

### Text call tree without installing anything

```bash
BACKEND_PID=$(cat perf/results/backend-native.pid)
sample "$BACKEND_PID" 120 -file perf/results/cpu-sample.txt &
# in another terminal or same shell, drive load for ~120s:
VUS=50 DURATION=120s RAMP=10s k6 run perf/k6/mixed.js
wait
less perf/results/cpu-sample.txt
```

### Instruments / xctrace (flame graph UI)

```bash
BACKEND_PID=$(cat perf/results/backend-native.pid)
xctrace record --template 'Time Profiler' --attach "$BACKEND_PID" \
  --time-limit 120s --output perf/results/time-profile.trace &
VUS=50 DURATION=120s RAMP=10s k6 run perf/k6/mixed.js
wait
open perf/results/time-profile.trace
```

### Optional: samply (flame graph in Firefox Profiler UI)

```bash
# install once: cargo install samply
# Launch the backend under samply instead of starting it manually:
samply record -- ./target/release/sample-rust-boot
# then in another terminal:
VUS=50 DURATION=120s RAMP=10s k6 run perf/k6/mixed.js
# Press Ctrl-C in the samply terminal; it opens the profile URL.
```

For line numbers in profiles, build with
`CARGO_PROFILE_RELEASE_DEBUG=line-tables-only` (step 2).

To see SQL-level slowness for one diagnostic run, restart the backend with
`RUST_LOG=info,sqlx=debug` and repeat a stage; compare with `RUST_LOG=warn`
(the normal measurement setting, since logging has a cost).

## 6. Memory leak detection

### 6a. RSS time series (fast signal)

`process.csv` from every `run-matrix.sh` stage is the primary signal; the
summary computes the slope. For a long soak:

```bash
# Mixed profile, 25 VUs, 30 minutes hold (refresh of the bearer token is automatic)
DURATION=30m RAMP=30s perf/run-matrix.sh soak 25
python3 perf/monitor/summarize.py perf/results/<timestamp>-soak
```

If the RSS slope stays positive during the steady hold (e.g. > 1 MB/min) or
FDs/threads keep climbing, confirm with DHAT.

### 6b. DHAT heap profiling (allocation sites)

The sample has an optional `dhat-heap` feature (see
`examples/sample-rust-boot/Cargo.toml` and `src/main.rs`):

```bash
# Build a profiled binary (overwrites target/release/sample-rust-boot).
CARGO_PROFILE_RELEASE_DEBUG=line-tables-only cargo build --release -p sample-rust-boot --features dhat-heap

# Restart the backend with DHAT enabled and a dedicated output file.
kill -INT $(cat perf/results/backend-native.pid)   # graceful stop of the previous process
rm -f examples/sample-rust-boot/acme.db
DHAT_OUT="$PWD/perf/results/dhat-heap.json" RUST_LOG=warn \
  ./target/release/sample-rust-boot > perf/results/backend-dhat.log 2>&1 &
echo $! > perf/results/backend-native.pid

# Drive the soak (DHAT adds overhead; reduce VUs if the machine saturates)
DURATION=15m RAMP=30s perf/run-matrix.sh soak 10

# IMPORTANT: stop with SIGINT (Ctrl-C) so main returns and DHAT writes the file.
kill -INT $(cat perf/results/backend-native.pid)
sleep 5
ls -lh perf/results/dhat-heap.json
```

Open <https://nnethercote.github.io/dh_view/dh_view.html>, load
`perf/results/dhat-heap.json`, and inspect **Total** allocations
(`Total bytes`, `Total blocks`), and **At t-end** (live bytes/blocks) sorted
by size. The top allocation sites with growing `At t-end` are the leak
candidates; their stack traces point at the Rust functions.

Notes:

- DHAT writes the report only on a graceful exit. `kill -INT` (or Ctrl-C) is
  handled by `tokio::signal::ctrl_c()` in `rust_boot_core::run_with`, `main`
  returns, and the `_dhat` guard drops. `kill` (SIGTERM) will not write it.
- DHAT tracks the whole process lifetime, so start it, run the workload, then
  stop it. It is slower than a normal build; use it for confirmation, not for
  the final latency numbers.
- After DHAT runs, rebuild without the feature (`cargo build --release -p
  sample-rust-boot`) or keep using the sampled binary for further runs.

### 6c. macOS cross-check on a live PID

```bash
BACKEND_PID=$(cat perf/results/backend-native.pid)
vmmap "$BACKEND_PID" | less       # region growth (MALLOC_*, mapped files)
heap  "$BACKEND_PID" | head -50   # malloc size classes / counts
leaks "$BACKEND_PID"              # obvious unreachable allocations
```

## 7. Optional: container-fidelity runs

For measurements with the backend inside Docker (useful to compare against
native), use the `container` profile of the separate compose file:

```bash
docker compose -f perf/docker-compose.perf.yml --profile container up -d --build
# Backend is published on host port 8085, as in the sample compose.
BASE_URL=http://localhost:8085 k6 run perf/k6/smoke.js

# Sample only the backend container:
perf/monitor/sample_container.sh acme-perf-backend perf/results/container-process.csv 1 &
BASE_URL=http://localhost:8085 DURATION=10s perf/run-matrix.sh mixed 10
```

`run-matrix.sh` auto-detects a native PID if one is running; for container-only
runs pass `SAMPLE_PROCESS=0` (or `BACKEND_PID=` empty) to disable native
sampling and let `sample_container.sh` cover CPU/memory.

## 8. Cleanup

```bash
kill -INT $(cat perf/results/backend-native.pid) 2>/dev/null || true
rm -f examples/sample-rust-boot/acme.db perf/results/dhat-heap.json
docker compose -f perf/docker-compose.perf.yml down -v
```

`perf/results/` is ignored by git (`perf/.gitignore`).
