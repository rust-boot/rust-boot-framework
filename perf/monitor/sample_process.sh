#!/usr/bin/env bash
# Sample ONE native process (the sample-rust-boot backend) once per interval
# into a CSV: timestamp,pid,rss_mb,vsz_mb,cpu_pct,threads,fds
#
# Usage: perf/monitor/sample_process.sh <pid> <out.csv> [interval_seconds]
# Stops automatically when the PID exits (or on SIGTERM/SIGINT).
set -euo pipefail

PID="${1:?usage: sample_process.sh <pid> <out.csv> [interval_seconds]}"
OUT="${2:?usage: sample_process.sh <pid> <out.csv> [interval_seconds]}"
INTERVAL="${3:-1}"

mkdir -p "$(dirname "$OUT")"
printf 'timestamp,pid,rss_mb,vsz_mb,cpu_pct,threads,fds\n' > "$OUT"

while kill -0 "$PID" 2>/dev/null; do
  now=$(date -u +"%Y-%m-%dT%H:%M:%SZ")
  fds=$(lsof -p "$PID" 2>/dev/null | wc -l | tr -d ' ')
  # macOS/BSD and Linux ps both accept these fields; rss/vsz are KiB.
  line=$(ps -o rss= -o vsz= -o %cpu= -p "$PID" 2>/dev/null | tr -s ' ' || true)
  if [ -z "${line// /}" ]; then
    break
  fi
  # Thread count: Linux `ps -o thcount=`; macOS/BSD needs `ps -M` (one row
  # per thread, minus the header).
  threads=$(ps -o thcount= -p "$PID" 2>/dev/null | tr -d '[:space:]' || true)
  case "$threads" in
    *[!0-9]*|'') threads="" ;;
  esac
  if [ -z "$threads" ]; then
    threads=$(ps -M -p "$PID" 2>/dev/null | tail -n +2 | wc -l | tr -d ' ')
  fi
  printf '%s\n' "$line" | awk -v ts="$now" -v pid="$PID" -v fds="$fds" -v thr="$threads" '
    NF >= 3 {
      printf "%s,%s,%.2f,%.2f,%.2f,%s,%s\n", ts, pid, $1/1024, $2/1024, $3, thr, fds
    }' >> "$OUT"
  sleep "$INTERVAL"
done
