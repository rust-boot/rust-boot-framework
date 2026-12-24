#!/usr/bin/env bash
# Drive one k6 scenario across a concurrency ladder while sampling ONLY the
# native backend process (CPU / RSS / threads / FDs).
#
# Usage:
#   perf/run-matrix.sh <scenario> <vus> [<vus> ...]
#
#   <scenario>  k6 script under perf/k6, with or without .js
#                (health, auth, read, write, downstream, mixed, soak)
#   <vus>        one or more target VU counts, e.g. 1 10 25 50 100
#
# Environment overrides:
#   BASE_URL        backend URL                    (http://localhost:8080)
#   KEYCLOAK_URL    Keycloak URL                   (http://localhost:8081)
#   BACKEND_PID    PID to sample                   (auto: pgrep release binary)
#   DURATION        steady hold per VU stage       (2m)
#   RAMP            ramp-up per VU stage           (5s)
#   WARMUP          warm-up run before the ladder   (30s; SKIP_WARMUP=1 to skip)
#   OUT_DIR         results directory               ($PWD/perf/results/<ts>-<scenario>)
#   SAMPLE_INTERVAL sampler period in seconds      (1)
#   SAMPLE_PROCESS  set 0 to disable PID sampling  (1)
#   SETTLE           pause between stages           (5)
#
# Scenario-specific env (passed straight to k6's __ENV):
#   DOWNSTREAM=jwt|mtls|mix   (for downstream.js)
#
# Examples:
#   perf/run-matrix.sh read 1 10 25 50 100
#   perf/run-matrix.sh write 1 10 25
#   DOWNSTREAM=jwt perf/run-matrix.sh downstream 10 50
#   DURATION=30m perf/run-matrix.sh soak 25
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

if [ "$#" -lt 2 ]; then
  sed -n '2,35p' "${BASH_SOURCE[0]}"
  exit 2
fi

SCENARIO="$1"
shift
[[ "$SCENARIO" == *.js ]] || SCENARIO="${SCENARIO}.js"
K6_FILE="$SCRIPT_DIR/k6/$SCENARIO"
if [ ! -f "$K6_FILE" ]; then
  echo "no such k6 scenario: $K6_FILE" >&2
  exit 2
fi

BASE_URL="${BASE_URL:-http://localhost:8080}"
KEYCLOAK_URL="${KEYCLOAK_URL:-http://localhost:8081}"
KEYCLOAK_REALM="${KEYCLOAK_REALM:-acme}"
KEYCLOAK_CLIENT_ID="${KEYCLOAK_CLIENT_ID:-acme-web}"
PERF_USERNAME="${PERF_USERNAME:-admin}"
PERF_PASSWORD="${PERF_PASSWORD:-admin}"
DURATION="${DURATION:-2m}"
RAMP="${RAMP:-5s}"
WARMUP="${WARMUP:-30s}"
SAMPLE_INTERVAL="${SAMPLE_INTERVAL:-1}"
SETTLE="${SETTLE:-5}"

if [ "${SAMPLE_PROCESS:-1}" = "0" ]; then
  BACKEND_PID=""
elif [ -z "${BACKEND_PID+x}" ]; then
  BACKEND_PID="$(pgrep -f 'target/release/sample-rust-boot' | head -1 || true)"
fi

RUN_ID=$(date -u +%Y%m%dT%H%M%SZ)
OUT_DIR="${OUT_DIR:-$SCRIPT_DIR/results/${RUN_ID}-${SCENARIO%.js}}"
mkdir -p "$OUT_DIR"

fetch_token() {
  curl -fsS --max-time 10 \
    -X POST "$KEYCLOAK_URL/realms/$KEYCLOAK_REALM/protocol/openid-connect/token" \
    -d grant_type=password \
    -d client_id="$KEYCLOAK_CLIENT_ID" \
    -d username="$PERF_USERNAME" \
    -d password="$PERF_PASSWORD" 2>/dev/null \
    | jq -r '.access_token // empty' 2>/dev/null || true
}

{
  echo "run_id=$RUN_ID"
  echo "scenario=$SCENARIO"
  echo "base_url=$BASE_URL"
  echo "keycloak_url=$KEYCLOAK_URL"
  echo "backend_pid=${BACKEND_PID:-<none>}"
  echo "duration=$DURATION"
  echo "ramp=$RAMP"
  echo "warmup=$WARMUP"
  echo "vus=$*"
  echo "git_commit=$(git -C "$SCRIPT_DIR/.." rev-parse --short HEAD 2>/dev/null || echo unknown)"
  echo "k6_version=$(k6 version 2>/dev/null | head -1 || echo unknown)"
  echo "host=$(uname -a)"
} > "$OUT_DIR/metadata.txt"

echo "scenario : $SCENARIO"
echo "backend  : $BASE_URL (pid ${BACKEND_PID:-<none>})"
echo "results  : $OUT_DIR"
if [ -z "$BACKEND_PID" ]; then
  echo "WARNING: no backend PID found (set BACKEND_PID=...); process sampling disabled" >&2
fi

# One warm-up run so JWKS, pools and page cache are hot before stage 1.
FIRST_VU="$1"
if [ "${SKIP_WARMUP:-0}" != "1" ]; then
  echo "warm-up   : ${FIRST_VU} VUs for $WARMUP"
  k6 run --quiet --no-thresholds \
    -e BASE_URL="$BASE_URL" \
    -e VUS="$FIRST_VU" -e DURATION="$WARMUP" -e RAMP=5s \
    "$K6_FILE" > "$OUT_DIR/warmup.log" 2>&1 \
    || echo "WARNING: warm-up run failed (see $OUT_DIR/warmup.log)" >&2
fi

for VU in "$@"; do
  STAGE_DIR="$OUT_DIR/${VU}vu"
  mkdir -p "$STAGE_DIR"

  MON_PID=""
  if [ -n "$BACKEND_PID" ] && [ "${SAMPLE_PROCESS:-1}" != "0" ]; then
    "$SCRIPT_DIR/monitor/sample_process.sh" "$BACKEND_PID" "$STAGE_DIR/process.csv" "$SAMPLE_INTERVAL" &
    MON_PID=$!
  fi

  echo "=== $SCENARIO @ ${VU} VUs ==="
  set +e
  k6 run --no-thresholds \
    -e BASE_URL="$BASE_URL" \
    -e VUS="$VU" -e DURATION="$DURATION" -e RAMP="$RAMP" \
    --summary-export "$STAGE_DIR/k6.json" \
    "$K6_FILE" > "$STAGE_DIR/k6.log" 2>&1
  K6_EXIT=$?
  set -e

  if [ -n "$MON_PID" ]; then
    kill "$MON_PID" 2>/dev/null || true
    wait "$MON_PID" 2>/dev/null || true
  fi

  # Backend's own Prometheus metrics + health after each stage.
  TOKEN=$(fetch_token)
  if [ -n "$TOKEN" ]; then
    "$SCRIPT_DIR/monitor/scrape_actuator.sh" "$TOKEN" "$STAGE_DIR/actuator" \
      || echo "WARNING: actuator scrape failed for ${VU}vu" >&2
  fi

  echo "k6 exit=$K6_EXIT -> $STAGE_DIR"
  grep -E 'http_reqs|http_req_failed|http_req_duration|ep_' "$STAGE_DIR/k6.log" \
    | tail -n 20 || true

  sleep "$SETTLE"
done

echo
python3 "$SCRIPT_DIR/monitor/summarize.py" "$OUT_DIR" || true
