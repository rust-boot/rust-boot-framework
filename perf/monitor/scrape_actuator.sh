#!/usr/bin/env bash
# One-shot scrape of the backend's own Prometheus metrics + health.
# Outputs:
#   <out_prefix>.prom     GET /actuator/metrics  (Prometheus text)
#   <out_prefix>.health   GET /actuator/health
#
# Usage: perf/monitor/scrape_actuator.sh <token> <out_prefix>
#        BASE_URL=http://localhost:8085 perf/monitor/scrape_actuator.sh "$TOKEN" /tmp/m
set -euo pipefail

TOKEN="${1:?usage: scrape_actuator.sh <token> <out_prefix>}"
PREFIX="${2:?usage: scrape_actuator.sh <token> <out_prefix>}"
BASE_URL="${BASE_URL:-http://localhost:8080}"
BASE_URL="${BASE_URL%/}"

mkdir -p "$(dirname "$PREFIX")"
curl -fsS --max-time 15 \
  -H "Authorization: Bearer $TOKEN" \
  -H "Accept: text/plain" \
  "$BASE_URL/actuator/metrics" > "${PREFIX}.prom"
curl -fsS --max-time 15 \
  -H "Authorization: Bearer $TOKEN" \
  -H "Accept: application/json" \
  "$BASE_URL/actuator/health" > "${PREFIX}.health"
