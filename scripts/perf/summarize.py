#!/usr/bin/env python3
"""Summarize VidCraft ``PV_PERF_LOG`` frame CSV files (Phase 10 harness).

Usage:
    summarize.py FRAMES.csv [FRAMES.csv ...]
    summarize.py --compare BASELINE.csv CANDIDATE.csv

Only the standard library is used. Percentiles are linear-interpolated, the
same rule as ``src/perf.rs``.
"""

from __future__ import annotations

import argparse
import csv
import sys

STAGES = ("interval_ms", "events_ms", "panels_ms", "video_ms")


def percentile(sorted_values: list[float], fraction: float) -> float:
    if not sorted_values:
        return 0.0
    fraction = min(max(fraction, 0.0), 1.0)
    position = fraction * (len(sorted_values) - 1)
    lower = int(position)
    upper = min(lower + 1, len(sorted_values) - 1)
    weight = position - lower
    return sorted_values[lower] * (1.0 - weight) + sorted_values[upper] * weight


def load(path: str) -> dict[str, list[float]]:
    columns: dict[str, list[float]] = {stage: [] for stage in STAGES}
    rows = 0
    with open(path, newline="", encoding="utf-8") as handle:
        for row in csv.DictReader(handle):
            rows += 1
            for stage in STAGES:
                try:
                    columns[stage].append(float(row.get(stage) or 0.0))
                except ValueError:
                    pass
    columns["playlist_rows"] = [float(rows)]
    return columns


def summary(path: str) -> dict[str, float]:
    data = load(path)
    result: dict[str, float] = {"passes": data["playlist_rows"][0]}
    for stage in STAGES:
        values = sorted(data[stage])
        result[f"{stage}_mean"] = sum(values) / len(values) if values else 0.0
        result[f"{stage}_p50"] = percentile(values, 0.50)
        result[f"{stage}_p95"] = percentile(values, 0.95)
        result[f"{stage}_p99"] = percentile(values, 0.99)
        result[f"{stage}_max"] = values[-1] if values else 0.0
    return result


def print_summary(path: str) -> None:
    s = summary(path)
    print(f"{path}: {s['passes']:.0f} passes")
    print(
        "  interval ms  p50 {:7.2f}  p95 {:7.2f}  p99 {:7.2f}  max {:7.2f}".format(
            s["interval_ms_p50"], s["interval_ms_p95"], s["interval_ms_p99"], s["interval_ms_max"]
        )
    )
    for stage in ("events_ms", "panels_ms", "video_ms"):
        print(
            "  {:10s} mean {:7.2f}  p95 {:7.2f}  max {:7.2f}".format(
                stage,
                s[f"{stage}_mean"],
                s[f"{stage}_p95"],
                s[f"{stage}_max"],
            )
        )


def compare(baseline: str, candidate: str) -> None:
    b = summary(baseline)
    c = summary(candidate)
    print(f"baseline  {baseline}")
    print(f"candidate {candidate}")
    print(f"  {'metric':22s} {'baseline':>10s} {'candidate':>10s} {'delta':>9s}")
    for metric in ("interval_ms_p50", "interval_ms_p95", "interval_ms_p99",
                   "events_ms_mean", "panels_ms_mean", "video_ms_mean"):
        base = b[metric]
        cand = c[metric]
        delta = (cand - base) / base * 100.0 if base else 0.0
        print(f"  {metric:22s} {base:10.2f} {cand:10.2f} {delta:+8.1f}%")


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("files", nargs="*", help="frame CSV files")
    parser.add_argument("--compare", nargs=2, metavar=("BASELINE", "CANDIDATE"))
    args = parser.parse_args()
    try:
        if args.compare:
            compare(*args.compare)
            return 0
        if not args.files:
            parser.print_usage(sys.stderr)
            return 2
        for path in args.files:
            print_summary(path)
        return 0
    except OSError as error:
        print(f"summarize.py: {error}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
