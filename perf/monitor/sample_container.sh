#!/usr/bin/env bash
# Container-fidelity variant of sample_process.sh: samples ONE container's
# CPU/memory (and its process list count) via `docker stats`.
# Only used when the backend runs from the "container" compose profile
# (BASE_URL=http://localhost:8085).
#
# Usage: perf/monitor/sample_container.sh <container_name> <out.csv> [interval_seconds]
# Output: timestamp,container,cpu_pct,mem_mb,mem_pct,processes
set -euo pipefail

NAME="${1:?usage: sample_container.sh <container> <out.csv> [interval_seconds]}"
OUT="${2:?usage: sample_container.sh <container> <out.csv> [interval_seconds]}"
INTERVAL="${3:-1}"

mkdir -p "$(dirname "$OUT")"
printf 'timestamp,container,cpu_pct,mem_mb,mem_pct,processes\n' > "$OUT"

while docker inspect "$NAME" >/dev/null 2>&1; do
  now=$(date -u +"%Y-%m-%dT%H:%M:%SZ")
  stats=$(docker stats --no-stream --format '{{.CPUPerc}} {{.MemUsage}} {{.MemPerc}}' "$NAME" 2>/dev/null || true)
  procs=$(docker top "$NAME" 2>/dev/null | tail -n +2 | wc -l | tr -d ' ')
  if [ -n "$stats" ]; then
    printf '%s\n' "$stats" | awk -v ts="$now" -v name="$NAME" -v procs="$procs" '
      {
        cpu = $1; gsub(/%/, "", cpu)
        mem = $2; unit = toupper(substr(mem, length(mem)-2))
        # docker formats as 123.4MiB / 7.7GiB; normalize to MiB.
        raw = mem; sub(/[A-Za-z]+.*/, "", raw); raw += 0
        if (unit == "GIB") { raw = raw * 1024 }
        else if (unit == "KIB") { raw = raw / 1024 }
        mempct = $NF; gsub(/%/, "", mempct)
        printf "%s,%s,%s,%.2f,%s,%s\n", ts, name, cpu, raw, mempct, procs
      }' >> "$OUT"
  fi
  sleep "$INTERVAL"
done
