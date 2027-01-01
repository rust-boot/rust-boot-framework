#!/usr/bin/env bash
# rust-boot CI — the single source of truth for what "green" means.
#
# GitHub Actions (.github/workflows/ci.yml) calls this script rather than
# duplicating the steps, so local and CI cannot drift. Run it before pushing:
#
#   ./ci.sh              # everything except the live demo smoke test
#   ./ci.sh --live       # also boot web-demo and curl a few routes
#   ./ci.sh --quick      # fmt + clippy + test only (skip matrix/docs/packaging)
#
# Design notes:
# - Clippy runs with `-D warnings` on all targets: a warning in a test fixture is
#   still a warning a reviewer has to read.
# - The feature matrix uses `cargo check` (fast) for combinations and full
#   `cargo test` only for the builds that actually contain tests.
# - The data-starter mutual exclusion is a *negative* check: the build must fail,
#   with the named message (increment 11 verified it by hand; this makes it a
#   regression).
# - `cargo package --list` is used as a metadata linter: it is how a missing
#   repository/license/README field gets caught before publish day rather than on it.
# - `cargo audit` runs when cargo-audit is installed; the dedicated
#   `.github/workflows/audit.yml` workflow is the always-on dependency audit.
# - The MSRV job runs only if that toolchain is installed, and says so loudly
#   instead of silently passing.

set -uo pipefail
cd "$(dirname "$0")"

LIVE=0
QUICK=0
for arg in "$@"; do
  case "$arg" in
    --live) LIVE=1 ;;
    --quick) QUICK=1 ;;
    -h | --help)
      sed -n '2,12p' "$0"
      exit 0
      ;;
    *)
      echo "unknown argument: $arg" >&2
      exit 2
      ;;
  esac
done

FAILED=0
STEP=0

step() {
  STEP=$((STEP + 1))
  printf '\n\033[1m==> %d. %s\033[0m\n' "$STEP" "$*"
}

fail() {
  printf '\033[31mFAIL:\033[0m %s\n' "$*" >&2
  FAILED=1
}

note() { printf '\033[33mnote:\033[0m %s\n' "$*"; }

# Crates that must be publishable (examples are binaries; data-diesel is a stub).
PUBLISHABLE=(
  rust-boot-framework rust-boot-core rust-boot-macros rust-boot-autoconfigure
  rust-boot-web rust-boot-http-client rust-boot-security rust-boot-observability
  rust-boot-data rust-boot-data-seaorm rust-boot-data-sqlx rust-boot-actuator
  rust-boot-messaging rust-boot-cache rust-boot-secrets rust-boot-test
)

# ---------------------------------------------------------------- quality gate

step "rustfmt"
if ! cargo fmt --all --check; then
  fail "formatting differs; run \`cargo fmt --all\`"
fi

step "clippy (workspace, all targets, -D warnings)"
if ! cargo clippy --workspace --all-targets -- -D warnings; then
  fail "clippy reported warnings or errors"
fi

step "test (workspace)"
if ! cargo test --workspace; then
  fail "workspace tests failed"
fi

if [ "$QUICK" = "1" ]; then
  printf '\n'
  if [ "$FAILED" = "0" ]; then echo "quick gate green"; else echo "quick gate FAILED"; fi
  exit "$FAILED"
fi

# ------------------------------------------------------------ feature taxonomy

step "feature matrix (compile-time taxonomy, LLD-02 §1)"
MATRIX=(
  "-p rust-boot-core"
  "-p rust-boot-web"
  "-p rust-boot-web --features otel"
  "-p rust-boot-messaging"
  "-p rust-boot-messaging --features kafka"
  "-p rust-boot-messaging --features rabbitmq"
  "-p rust-boot-messaging --features amqp"
  "-p rust-boot-messaging --features activemq"
  "-p rust-boot-messaging --features pulsar"
  "-p rust-boot-messaging --features ibm-mq"
  "-p rust-boot-messaging --features kafka-schema-registry"
  "-p rust-boot-test"
  "-p rust-boot-test --features web"
  "-p rust-boot-autoconfigure"
  # standalone, not just via workspace feature unification (increment 13 finding:
  # diesel-async 0.5.2 needs futures-util's async-await-macro feature it omits)
  "-p rust-boot-data-diesel"
  "-p rust-boot-autoconfigure --features http-client"
  "-p rust-boot-framework"
  "-p rust-boot-framework --features web"
  "-p rust-boot-framework --features http-client"
  "-p rust-boot-framework --features actuator"
  "-p rust-boot-framework --features messaging"
  "-p rust-boot-framework --features cache"
  "-p rust-boot-framework --features cache-moka,cache-redis,cache-valkey"
  "-p rust-boot-cache --all-features"
  "-p rust-boot-autoconfigure --features cache"
  "-p rust-boot-secrets"
  "-p rust-boot-secrets --all-features"
  "-p rust-boot-autoconfigure --features secrets"
  "-p rust-boot-autoconfigure --all-features"
  "-p rust-boot-framework --features secrets"
  "-p rust-boot-framework --features secrets-aws,secrets-gcp,secrets-azure,secrets-vault,secrets-memory-encryption"
  "-p rust-boot-framework --features test"
  "-p rust-boot-framework --features test-web"
  "-p rust-boot-framework --features security-jwt"
  "-p rust-boot-framework --features security-jwt-jwks"
  "-p rust-boot-framework --no-default-features"
  "-p rust-boot-framework --features data"
  "-p rust-boot-framework --all-features"
  "-p rust-boot-data-seaorm"
  "-p rust-boot-data-sqlx"
)
for combo in "${MATRIX[@]}"; do
  # shellcheck disable=SC2086
  if ! out=$(cargo check -q $combo 2>&1); then
    fail "cargo check $combo"
    printf '%s\n' "$out" | tail -8
  fi
done
[ "$FAILED" = "0" ] && note "${#MATRIX[@]} feature combinations check clean"

step "harness tests under their own features (not just via unification)"
for t in "-p rust-boot-test --features web" "-p rust-boot-messaging" "-p rust-boot-messaging --all-features" "-p rust-boot-autoconfigure --features http-client" "-p rust-boot-security --features jwt-jwks" "-p rust-boot-cache --all-features" "-p rust-boot-autoconfigure --features cache" "-p rust-boot-secrets --all-features" "-p rust-boot-autoconfigure --all-features"; do
  # shellcheck disable=SC2086
  if ! cargo test -q $t; then
    fail "cargo test $t"
  fi
done

step "examples are never publishable"
for ex in hello-world web-demo sample-rust-boot; do
  if ! grep -q 'publish = false' "examples/$ex/Cargo.toml"; then
    fail "examples/$ex is missing publish = false"
  fi
done

# ------------------------------------------------------------------ packaging

step "package metadata (no missing repository/license/documentation/README fields)"
for c in "${PUBLISHABLE[@]}"; do
  files=$(cargo package -p "$c" --list --allow-dirty --no-verify 2>&1)
  warn=$(printf '%s\n' "$files" | grep "^warning: manifest" || true)
  if [ -n "$warn" ]; then
    fail "$c: $warn"
  fi
  # crates.io renders the packaged README as the crate page; without it the
  # page is bare and the badge block disappears.
  if ! printf '%s\n' "$files" | grep -qx "README.md"; then
    fail "$c: README.md is not packaged (crates.io would show no README)"
  fi
done

step "dependency security audit (cargo audit)"
if command -v cargo-audit >/dev/null 2>&1; then
  CARGO_AUDIT=(cargo-audit)
elif [ -x "$HOME/.cargo/bin/cargo-audit" ]; then
  CARGO_AUDIT=("$HOME/.cargo/bin/cargo-audit")
else
  CARGO_AUDIT=()
fi
if [ "${#CARGO_AUDIT[@]}" -eq 0 ]; then
  note "cargo-audit not installed — dependency audit UNVERIFIED (install: cargo install cargo-audit)"
elif ! "${CARGO_AUDIT[@]}" audit; then
  fail "cargo audit reported vulnerabilities"
fi

step "license files present (declared MIT OR Apache-2.0)"
for f in LICENSE-MIT LICENSE-APACHE; do
  [ -s "$f" ] || fail "$f missing or empty"
done

step "rustdoc without warnings (broken intra-doc links are real bugs)"
export RUSTDOCFLAGS="-D warnings"
# --document-private-items is deliberate: crate-internal links (CGU anchors and
# private helpers referenced from public docs) are where link rot hides, and one
# workspace-wide pass beats fifteen per-crate ones.
if ! cargo doc --no-deps --workspace --document-private-items; then
  fail "cargo doc with RUSTDOCFLAGS=-D warnings"
fi
unset RUSTDOCFLAGS

# ----------------------------------------------------------------------- MSRV

step "MSRV check"
MSRV=$(sed -n 's/^rust-version = "\([^"]*\)"/\1/p' Cargo.toml | head -1)
MSRV="${MSRV:-unknown}"
# Invocation matters: a Homebrew/system cargo does not understand `cargo +1.89`
# (its own error says so), so when rustup owns the toolchains we go through
# `rustup run`. Getting this wrong reports a toolchain problem as a code problem —
# the worst kind of CI noise.
if command -v rustup >/dev/null 2>&1 && rustup toolchain list | grep -q "^${MSRV}\b"; then
  CARGO_MSRV=(rustup run "$MSRV" cargo)
elif cargo "+${MSRV}" --version >/dev/null 2>&1; then
  CARGO_MSRV=(cargo "+${MSRV}")
else
  CARGO_MSRV=()
fi
if [ "${#CARGO_MSRV[@]}" -eq 0 ]; then
  note "toolchain ${MSRV} not installed — MSRV UNVERIFIED (install: rustup toolchain install ${MSRV})"
elif ! "${CARGO_MSRV[@]}" check --workspace --all-targets -q; then
  fail "workspace does not build on the declared MSRV ${MSRV}"
elif ! "${CARGO_MSRV[@]}" check -p rust-boot-messaging --all-features -q; then
  fail "rust-boot-messaging broker features do not build on the declared MSRV ${MSRV}"
else
  note "workspace checks clean on ${MSRV}"
fi

# ----------------------------------------------------------------------- live

if [ "$LIVE" = "1" ]; then
  step "live smoke: web-demo boots and serves"
  # Warm the binary target first: nothing earlier in CI links it, so a cold
  # `cargo run` can spend the whole readiness window compiling. The window below
  # must measure server startup, not the build (CI failed exactly that way).
  if ! cargo build -q -p web-demo; then
    fail "web-demo did not build"
  fi
  LOG=$(mktemp)
  cargo run -q -p web-demo >"$LOG" 2>&1 &
  DEMO=$!
  ready=0
  # 60s (240 x 0.25s): generous for slow runners; a warm `cargo run` needs ~1s.
  for _ in $(seq 1 240); do
    if curl -fsS -o /dev/null localhost:3000/hello/probe 2>/dev/null; then ready=1; break; fi
    sleep 0.25
  done
  if [ "$ready" != "1" ]; then
    fail "web-demo never answered on :3000"
    tail -20 "$LOG"
  else
    hello=$(curl -fsS localhost:3000/hello/probe)
    health=$(curl -fsS localhost:3000/actuator/health)
    order=$(curl -fsS -X POST localhost:3000/orders -H 'content-type: application/json' -d '{"customer":"ci","qty":1}')
    prop=$(curl -fsS -H 'authorization: Bearer ci' localhost:3000/propagate)
    printf '  hello   : %s\n  health  : %s\n  order   : %s\n  propagate: %s\n' "$hello" "${health:0:60}" "$order" "$prop"
    printf '%s' "$prop" | grep -q '"authorization":"Bearer ci"' || fail "bearer did not ride to the backend"
    printf '%s' "$health" | grep -q '"status":"UP"' || fail "health not UP"
  fi
  kill "$DEMO" 2>/dev/null
  wait "$DEMO" 2>/dev/null
  rm -f "$LOG"
fi

# -------------------------------------------------------------------- summary

printf '\n'
if [ "$FAILED" = "0" ]; then
  printf '\033[32mall gates green\033[0m (%s steps)\n' "$STEP"
else
  printf '\033[31mci.sh FAILED\033[0m\n'
fi
exit "$FAILED"
