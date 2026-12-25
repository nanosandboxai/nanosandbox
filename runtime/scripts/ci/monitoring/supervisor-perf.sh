#!/usr/bin/env bash
# Where the host supervisor's time goes (informational; writes
# supervisor-perf.md): one monitored sandbox with every layer on (B of the
# gates), the overhead gate's `real` workload run [runs] times and then the
# throughput gate's stream, while `perf record` samples that sandbox's
# supervisor process (`nanosb __supervise`, release build, its symbols).
# Linux only; needs `perf` for the running kernel and permission to profile
# the runner user's own process (perf_event_paranoid <= 1, set here with
# sudo when allowed).
#
# Usage: supervisor-perf.sh <nanosb binary> [runs]
set -euo pipefail
BIN="${1:?usage: supervisor-perf.sh <nanosb binary> [runs]}"
RUNS="${2:-5}"
HERE="$(cd "$(dirname "$0")" && pwd)"
. "$HERE/lib-ksensor.sh"
. "$HERE/overhead-workloads.sh"
N="supperf-$$"
OUT="supervisor-perf.md"
WORK="$(mktemp -d)"
cleanup() { "$BIN" rm -f "$N" >/dev/null 2>&1 || true; rm -rf "$WORK"; }
trap cleanup EXIT
command -v perf >/dev/null || { echo "supervisor-perf: no perf; skipped" | tee "$OUT"; exit 0; }
[ "$(cat /proc/sys/kernel/perf_event_paranoid)" -le 1 ] || sudo -n sysctl -qw kernel.perf_event_paranoid=1 || true

"$BIN" run --name "$N" --exec --detach --memory 2048 --timeout 3600 docker.io/library/python:3.12-alpine sleep 3500 >/dev/null
ks_wait_exec "$BIN" "$N"
"$BIN" exec "$N" --shell -- "$SETUP" | grep setup-ok >/dev/null || { echo "FAIL: setup"; exit 1; }
SUP="$(ps -eo pid=,args= | awk -v n="$N" '$0 ~ n && /__supervise/ && !p {print $1; p=1}')" || true
[ -n "$SUP" ] || { echo "FAIL: no supervisor process"; exit 1; }

profile() { # <label> <command...>
  local label="$1"; shift
  set +o pipefail  # `head` ends the report pipes early
  perf record -q -g -F 999 -p "$SUP" -o "$WORK/$label.data" -- sleep 600 >/dev/null 2>&1 &
  local pp=$!
  sleep 1
  local t0; t0=$(date +%s%N)
  "$@"
  local t1; t1=$(date +%s%N)
  local cpu0; cpu0=$(awk '{print $14 + $15}' "/proc/$SUP/stat")
  kill -INT "$pp" 2>/dev/null || true; wait "$pp" 2>/dev/null || true
  {
    echo "## $label ($(( (t1 - t0) / 1000000 )) ms wall)"
    echo
    echo '```'
    perf report -i "$WORK/$label.data" --stdio --no-children --sort comm,dso,sym -g none 2>/dev/null \
      | grep -v '^#' | grep -v '^$' | head -50
    echo '```'
    echo
    echo "### By thread"
    echo
    echo '```'
    perf report -i "$WORK/$label.data" --stdio --no-children --sort comm -g none 2>/dev/null \
      | grep -v '^#' | grep -v '^$' | head -20
    echo '```'
    echo
    echo "### Callers (top symbols)"
    echo
    echo '```'
    perf report -i "$WORK/$label.data" --stdio --no-children --sort sym -g caller,0.5,callee --percent-limit 4 2>/dev/null \
      | grep -v '^#' | grep -v '^$' | head -120
    echo '```'
    echo
    echo "supervisor CPU ticks so far: $cpu0"
    echo
  } >> "$OUT"
}
real_runs() { for _ in $(seq 1 "$RUNS"); do "$BIN" exec "$N" --shell -- "$REAL" >/dev/null; done; }
stream_runs() { for _ in $(seq 1 "$RUNS"); do "$BIN" exec "$N" --shell -- "yes 0123456789abcdef | head -c 268435456" | wc -c >/dev/null; done; }

{ echo "# Supervisor profile ($(ks_arch), $(ks_mode) mode, $RUNS runs each)"; echo; } > "$OUT"
profile real real_runs
profile stream stream_runs
ks_stop "$BIN" "$N"
cat "$OUT"
