#!/usr/bin/env bash
# Where the exec throughput gate's time goes inside the guest
# (informational; writes exec-throughput-perf.md): one sandbox with the
# proc layer off (A) and one with every layer on (B), the gate's workload
# (`yes | head -c` streamed out through `nanosb exec`) run [runs] times in
# each while `perf record -a` samples every guest CPU (cpu-clock: nested
# guests have no PMU). Reports, per variant, the run times, the guest's
# system/user ticks, context switches and interrupts over the runs, and the
# top kernel and user symbols by sample.
#
# Usage: exec-throughput-perf.sh <nanosb binary> [MiB per run] [runs]
set -euo pipefail
BIN="${1:?usage: exec-throughput-perf.sh <nanosb binary> [MiB] [runs]}"
MIB="${2:-256}"
RUNS="${3:-5}"
BYTES=$((MIB * 1024 * 1024))
HERE="$(cd "$(dirname "$0")" && pwd)"
. "$HERE/lib-ksensor.sh"
WORK="$(mktemp -d)"
IMG=docker.io/library/alpine:latest
VARIANTS="${PERF_VARIANTS:-A B}"
name() { echo "tperf-$1-$$"; }
cleanup() { for v in $VARIANTS; do "$BIN" rm -f "$(name "$v")" >/dev/null 2>&1 || true; done; rm -rf "$WORK"; }
trap cleanup EXIT
mkdir -p "$WORK/policy"; chmod 700 "$WORK/policy"
printf 'layers:\n  proc: false\n' > "$WORK/policy/proc-off.yml"; chmod 600 "$WORK/policy/proc-off.yml"

OUT="exec-throughput-perf.md"
{ echo "# Exec throughput: guest profile ($(ks_arch), ${MIB} MiB x ${RUNS})"; echo; } > "$OUT"

for v in $VARIANTS; do
  n="$(name "$v")"
  case "$v" in
    A) NANOSB_MONITOR_POLICY="$WORK/policy/proc-off.yml" "$BIN" run --name "$n" --exec --detach --memory 1024 --timeout 3600 "$IMG" sleep 3500 >/dev/null ;;
    *) "$BIN" run --name "$n" --exec --detach --memory 1024 --timeout 3600 "$IMG" sleep 3500 >/dev/null ;;
  esac
  ks_wait_exec "$BIN" "$n"
  "$BIN" exec "$n" --shell -- 'apk add -q perf >/dev/null 2>&1 || apk add -q perf; sysctl -qw kernel.kptr_restrict=0 kernel.perf_event_paranoid=-1 2>/dev/null; true' >&2
  "$BIN" exec "$n" --shell -- 'head -1 /proc/stat; grep -E "^ctxt|^intr" /proc/stat | cut -c1-40; cat /proc/softirqs' > "$WORK/$v.before"
  # perf runs in its own exec session for the whole of the runs.
  "$BIN" exec "$n" --shell -- 'cd /tmp && exec perf record -q -a -g -e cpu-clock -F 499 -o /tmp/perf.data -- sleep 600' >"$WORK/$v.perf.log" 2>&1 &
  pp=$!
  sleep 3
  : > "$WORK/$v.times"
  for i in $(seq 1 "$RUNS"); do
    s=$(python3 -c "import time; print(time.time_ns())")
    got=$("$BIN" exec "$n" --shell -- "yes 0123456789abcdef | head -c $BYTES" | wc -c)
    e=$(python3 -c "import time; print(time.time_ns())")
    [ "$got" -eq "$BYTES" ] || { echo "FAIL: $n returned $got of $BYTES bytes" >&2; exit 1; }
    echo $(( (e - s) / 1000000 )) >> "$WORK/$v.times"
  done
  "$BIN" exec "$n" --shell -- 'head -1 /proc/stat; grep -E "^ctxt|^intr" /proc/stat | cut -c1-40; cat /proc/softirqs' > "$WORK/$v.after"
  "$BIN" exec "$n" --shell -- 'pkill -INT -f "perf record" ; for i in $(seq 1 60); do pgrep -f "perf record" >/dev/null || break; sleep 1; done' >&2 || true
  wait "$pp" || true
  {
    echo "## $v"
    echo
    echo "Run times (ms): $(tr '\n' ' ' < "$WORK/$v.times")"
    echo
    echo '```'
    echo "before:"; cat "$WORK/$v.before"; echo "after:"; cat "$WORK/$v.after"
    echo '```'
    echo
    echo "### Top symbols (all CPUs, self samples)"
    echo
    echo '```'
    "$BIN" exec "$n" --shell -- 'cd /tmp && perf report -i /tmp/perf.data --stdio --no-children --sort comm,dso,sym -g none 2>/dev/null | grep -v "^#" | grep -v "^$" | head -60' || echo "(perf report failed; perf log: $(tail -3 "$WORK/$v.perf.log"))"
    echo '```'
    echo
    echo "### Callers of the top kernel symbols"
    echo
    echo '```'
    "$BIN" exec "$n" --shell -- 'cd /tmp && perf report -i /tmp/perf.data --stdio --no-children --sort sym -g caller,0.5,callee --percent-limit 3 2>/dev/null | grep -v "^#" | grep -v "^$" | head -150' || true
    echo '```'
    echo
  } >> "$OUT"
  "$BIN" rm -f "$n" >/dev/null 2>&1 || true
done
cat "$OUT"
