#!/usr/bin/env bash
# Run one VidCraft workload N times with the Phase 10 perf harness.
#
# Usage: run-workload.sh <name> <runs> <seconds> [media-file]
# Env:
#   VIDCRAFT_BIN  binary to run (default: <repo>/target/release/vidcraft)
#   PERF_OUT      result directory (default: <repo>/.agent-data/references/perf)
#   PERF_CONFIG   extra config lines for the temp config file (printf %s\n)
#   PERF_LOG      set PV_PERF_LOG (default 1; 0 measures the harness overhead)
#   PERF_WAIT     seconds to wait before sampling starts (default 2)
#
# For every run it saves the app frame CSV (<name>-runN-frames.csv) and a
# process sample (<name>-runN-process.csv>: startup, CPU ticks, RSS).
set -euo pipefail

root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
name=${1:?usage: run-workload.sh <name> <runs> <seconds> [media-file]}
runs=${2:-5}
seconds=${3:-10}
media=${4:-}
bin=${VIDCRAFT_BIN:-$root/target/release/vidcraft}
out=${PERF_OUT:-$root/.agent-data/references/perf}
wait_before_sample=${PERF_WAIT:-2}
perf_log=${PERF_LOG:-1}

if [ ! -x "$bin" ]; then
  echo "missing binary: $bin (cargo build --release first)" >&2
  exit 1
fi
mkdir -p "$out"

for run in $(seq 1 "$runs"); do
  cfg=$(mktemp -d "${TMPDIR:-/tmp}/vidcraft-perf-cfg.XXXXXX")
  run_dir=$(mktemp -d "${TMPDIR:-/tmp}/vidcraft-perf-run.XXXXXX")
  mkdir -p "$cfg/VidCraft"
  {
    echo 'schemaVersion=1'
    if [ -n "${PERF_CONFIG:-}" ]; then
      printf '%s\n' "$PERF_CONFIG"
    fi
  } > "$cfg/VidCraft/config"

  args=()
  [ -n "$media" ] && args+=("$media")

  start_ns=$(date +%s%N)
  TMPDIR="$run_dir" XDG_CONFIG_HOME="$cfg" PV_PERF_LOG="$perf_log" \
    "$bin" "${args[@]}" >/dev/null 2>"$run_dir/stderr" &
  pid=$!

  # Startup-to-window measurement (best effort, needs xdotool/xprop).
  wid=""
  if [ -n "${DISPLAY:-}" ] && command -v xdotool >/dev/null; then
    for _ in $(seq 1 500); do
      for w in $(xdotool search --name vidcraft 2>/dev/null || true); do
        if xprop -id "$w" _NET_WM_PID 2>/dev/null | grep -q "= $pid$"; then
          wid=$w
          break 2
        fi
      done
      sleep 0.01
    done
  fi
  end_ns=$(date +%s%N)
  startup_ms=$(( (end_ns - start_ns) / 1000000 ))

  sleep "$wait_before_sample"
  ticks1=$(awk '{print $14+$15}' "/proc/$pid/stat")
  rss1=$(awk '/VmRSS/{print $2}' "/proc/$pid/status")
  sleep "$seconds"
  ticks2=$(awk '{print $14+$15}' "/proc/$pid/stat")
  rss2=$(awk '/VmRSS/{print $2}' "/proc/$pid/status")

  kill -TERM "$pid" 2>/dev/null || true
  wait "$pid" 2>/dev/null || true

  csv=$(find "$run_dir" -name 'vidcraft-perf-*.csv' | head -1)
  if [ -n "$csv" ]; then
    cp "$csv" "$out/$name-run$run-frames.csv"
  fi
  printf 'run,%s,startup_ms,%s,seconds,%s,cpu_ticks,%s,rss_start_kb,%s,rss_end_kb,%s\n' \
    "$run" "$startup_ms" "$seconds" "$((ticks2 - ticks1))" "$rss1" "$rss2" \
    > "$out/$name-run$run-process.csv"

  rm -rf "$cfg" "$run_dir"
  echo "$name run $run: startup=${startup_ms}ms ticks=$((ticks2 - ticks1)) rss=${rss1}..${rss2} KB"
done
