#!/usr/bin/env python3
"""Summarize a perf/results/<run> directory into markdown (+ csv).

Reads, per VU stage:
  <stage>/k6.json       k6 --summary-export
  <stage>/process.csv   monitor/sample_process.sh output (native backend)

Usage:
  perf/monitor/summarize.py perf/results/<run-dir>
  perf/monitor/summarize.py perf/results/<run-dir>/<scenario-dir>

Writes <dir>/summary.md and <dir>/summary.csv and prints the markdown.
"""

from __future__ import annotations

import csv
import json
import math
import sys
from datetime import datetime, timezone
from pathlib import Path


def metric_values(metrics: dict, name: str) -> dict:
    """k6 v2 exports metric values flat; older versions nest under `values`."""
    raw = metrics.get(name) or {}
    if "values" in raw and isinstance(raw["values"], dict):
        return raw["values"]
    return raw


def num(values: dict, key: str, default: float = float("nan")) -> float:
    v = values.get(key)
    if isinstance(v, (int, float)):
        return float(v)
    return default


def rate_of(values: dict, default: float = float("nan")) -> float:
    """Rate metric: k6 v2 uses `value` (or passes/fails); older uses `rate`."""
    if isinstance(values.get("rate"), (int, float)):
        return float(values["rate"])
    if isinstance(values.get("value"), (int, float)):
        return float(values["value"])
    passes = num(values, "passes", 0.0)
    fails = num(values, "fails", 0.0)
    total = passes + fails
    if total > 0:
        return fails / total
    return default


def check_rate_of(values: dict, default: float = float("nan")) -> float:
    """Pass rate for the `checks` metric."""
    if isinstance(values.get("rate"), (int, float)):
        return float(values["rate"])
    passes = num(values, "passes", 0.0)
    fails = num(values, "fails", 0.0)
    total = passes + fails
    if total > 0:
        return passes / total
    return default


def parse_ts(ts: str) -> float:
    dt = datetime.strptime(ts, "%Y-%m-%dT%H:%M:%SZ").replace(tzinfo=timezone.utc)
    return dt.timestamp()


def read_process_csv(path: Path) -> dict:
    out = {
        "rows": 0,
        "duration_s": float("nan"),
        "rss_start": float("nan"),
        "rss_peak": float("nan"),
        "rss_end": float("nan"),
        "rss_slope_mb_per_min": float("nan"),
        "cpu_avg": float("nan"),
        "cpu_max": float("nan"),
        "threads_max": float("nan"),
        "fds_max": float("nan"),
        "fds_end": float("nan"),
    }
    if not path.exists():
        return out

    rows = []
    with path.open(newline="") as fh:
        for row in csv.DictReader(fh):
            try:
                rows.append(
                    {
                        "t": parse_ts(row["timestamp"]),
                        "rss": float(row["rss_mb"]),
                        "cpu": float(row["cpu_pct"]),
                        "threads": float(row["threads"]),
                        "fds": float(row["fds"]),
                    }
                )
            except (KeyError, ValueError):
                continue
    if not rows:
        return out

    rss = [r["rss"] for r in rows]
    cpu = [r["cpu"] for r in rows]
    out["rows"] = len(rows)
    out["duration_s"] = rows[-1]["t"] - rows[0]["t"]
    out["rss_start"] = rss[0]
    out["rss_peak"] = max(rss)
    out["rss_end"] = rss[-1]
    out["cpu_avg"] = sum(cpu) / len(cpu)
    out["cpu_max"] = max(cpu)
    out["threads_max"] = max(r["threads"] for r in rows)
    out["fds_max"] = max(r["fds"] for r in rows)
    out["fds_end"] = rows[-1]["fds"]

    # Least-squares slope of RSS (MB) vs time (minutes).
    if len(rows) >= 3:
        xs = [(r["t"] - rows[0]["t"]) / 60.0 for r in rows]
        ys = rss
        mx = sum(xs) / len(xs)
        my = sum(ys) / len(ys)
        denom = sum((x - mx) ** 2 for x in xs)
        if denom > 0:
            out["rss_slope_mb_per_min"] = sum(
                (x - mx) * (y - my) for x, y in zip(xs, ys)
            ) / denom
    return out


def fmt(v: float, digits: int = 2) -> str:
    if v is None or (isinstance(v, float) and (math.isnan(v) or math.isinf(v))):
        return "-"
    return f"{v:.{digits}f}"


def main() -> int:
    if len(sys.argv) < 2:
        print(__doc__)
        return 2
    root = Path(sys.argv[1]).resolve()
    if not root.exists():
        print(f"no such directory: {root}", file=sys.stderr)
        return 2

    # Accept either the run dir (containing <vu>vu/) or one scenario dir.
    stage_dirs = []
    for d in [root] + sorted(root.iterdir()):
        if d.is_dir() and (d / "k6.json").exists():
            stage_dirs.append(d)
    if not stage_dirs:
        print(f"no k6.json found under {root}", file=sys.stderr)
        return 1

    def stage_sort_key(p: Path) -> tuple:
        name = p.name.lower().replace("vu", "")
        try:
            return (0, int(name), "")
        except ValueError:
            return (1, 0, p.name)

    stage_dirs.sort(key=stage_sort_key)

    scenario = root.name
    rows = []
    endpoint_sections = []

    for d in stage_dirs:
        try:
            data = json.loads((d / "k6.json").read_text())
        except (OSError, json.JSONDecodeError) as exc:
            print(f"WARNING: cannot read {d / 'k6.json'}: {exc}", file=sys.stderr)
            continue
        metrics = data.get("metrics", {})
        reqs = metric_values(metrics, "http_reqs")
        failed = metric_values(metrics, "http_req_failed")
        dur = metric_values(metrics, "http_req_duration")
        checks = metric_values(metrics, "checks")
        proc = read_process_csv(d / "process.csv")

        vus_label = d.name
        row = {
            "stage": vus_label,
            "requests": int(num(reqs, "count", 0)),
            "req_per_s": num(reqs, "rate", 0),
            "error_rate_pct": rate_of(failed, 0.0) * 100,
            "checks_pct": check_rate_of(checks) * 100,
            "avg_ms": num(dur, "avg"),
            "p95_ms": num(dur, "p(95)"),
            "p99_ms": num(dur, "p(99)"),
            "cpu_avg_pct": proc["cpu_avg"],
            "cpu_max_pct": proc["cpu_max"],
            "rss_start_mb": proc["rss_start"],
            "rss_peak_mb": proc["rss_peak"],
            "rss_end_mb": proc["rss_end"],
            "rss_slope_mb_per_min": proc["rss_slope_mb_per_min"],
            "threads_max": proc["threads_max"],
            "fds_max": proc["fds_max"],
            "samples": proc["rows"],
        }
        rows.append(row)

        ep_rows = []
        for name in sorted(metrics):
            if name.startswith("ep_") and name.endswith("_ms"):
                vals = metric_values(metrics, name)
                ep_rows.append(
                    (
                        name[3:-3],
                        num(vals, "avg"),
                        num(vals, "p(95)"),
                        num(vals, "p(99)"),
                        num(vals, "max"),
                    )
                )
        if ep_rows:
            endpoint_sections.append((vus_label, ep_rows))

    header = [
        ("stage", "Stage"),
        ("requests", "Requests"),
        ("req_per_s", "Req/s"),
        ("error_rate_pct", "Errors %"),
        ("checks_pct", "Checks %"),
        ("avg_ms", "avg ms"),
        ("p95_ms", "p95 ms"),
        ("p99_ms", "p99 ms"),
        ("cpu_avg_pct", "CPU avg %"),
        ("cpu_max_pct", "CPU max %"),
        ("rss_start_mb", "RSS start MB"),
        ("rss_peak_mb", "RSS peak MB"),
        ("rss_end_mb", "RSS end MB"),
        ("rss_slope_mb_per_min", "RSS slope MB/min"),
        ("threads_max", "Threads max"),
        ("fds_max", "FDs max"),
    ]

    lines = [f"# Performance summary: {scenario}", ""]
    lines.append("| " + " | ".join(label for _, label in header) + " |")
    lines.append("| " + " | ".join("---" for _ in header) + " |")
    for row in rows:
        cells = []
        for key, _ in header:
            val = row[key]
            if key == "stage":
                cells.append(str(val))
            elif key in ("requests",):
                cells.append(str(int(val)))
            elif key in ("threads_max", "fds_max"):
                cells.append(fmt(val, 0))
            else:
                cells.append(fmt(val, 2))
        lines.append("| " + " | ".join(cells) + " |")

    lines += ["", "## Per-endpoint latency (ms)", ""]
    for stage, ep_rows in endpoint_sections:
        lines.append(f"### {stage}")
        lines.append("")
        lines.append("| Endpoint | avg | p95 | p99 | max |")
        lines.append("| --- | --- | --- | --- | --- |")
        for name, avg, p95, p99, mx in ep_rows:
            lines.append(
                f"| {name} | {fmt(avg)} | {fmt(p95)} | {fmt(p99)} | {fmt(mx)} |"
            )
        lines.append("")

    lines += [
        "## Reading the numbers",
        "",
        "- **CPU avg/max %** is per-process, from `ps` (100% = one full core).",
        "  Sustained CPU near the core count means CPU saturation.",
        "- **RSS slope MB/min** is the least-squares slope over the stage. A",
        "  sustained positive slope during a long soak (> 1 MB/min) warrants a",
        "  DHAT profile; a jump that settles is allocator retention, not a leak.",
        "- **FDs max / Threads max** catch non-heap leaks (sockets, runtime tasks).",
        "- Errors % is `http_req_failed`; Checks % is k6 `check()` pass rate.",
        "",
    ]

    md = "\n".join(lines)
    (root / "summary.md").write_text(md)

    csv_keys = [k for k, _ in header]
    with (root / "summary.csv").open("w", newline="") as fh:
        writer = csv.DictWriter(fh, fieldnames=csv_keys)
        writer.writeheader()
        for row in rows:
            writer.writerow({k: row.get(k, "") for k in csv_keys})

    print(md)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
