#!/usr/bin/env bash
# The workload's last actions before it exits are recorded (design
# 2026-12-21 §4.4, review I3): with batched wake-ups up to 20 ms or 1 MiB of
# records wait in the sensor's ring buffer, so at the workload's end the
# guest init asks the relay to drain (fork init, KRUN_MONITOR: 'E' on the
# control socket) and powers off only after its 'D'.
#
# RUNS sandboxes (default 20) each write a burst to /tmp, then one last
# file, /tmp/last-<i>, and exit 3 at once. Each run must end stopped with
# exit code 3 (not 122: the drain was acknowledged), its last write must be
# in the log, and the log chain must verify.
# Runs in the rootfs mode of NANOSB_OCI_ROOTFS (unset: disk, dir: directory).
#
# Usage: drain-e2e.sh <nanosb binary>
set -euo pipefail
BIN="${1:?usage: drain-e2e.sh <nanosb binary>}"
HERE="$(cd "$(dirname "$0")" && pwd)"
. "$HERE/lib-ksensor.sh"
HOME_DIR="${NANOSB_HOME:-$HOME/.nanosandbox}"
RUNS="${RUNS:-20}"
WORK="$(mktemp -d)"
cleanup() { for i in $(seq 1 "$RUNS"); do "$BIN" rm -f "drain-$i-$$" >/dev/null 2>&1 || true; done; rm -rf "$WORK"; }
trap cleanup EXIT

for i in $(seq 1 "$RUNS"); do
  n="drain-$i-$$"
  "$BIN" run --name "$n" --exec --memory 1024 --timeout 120 docker.io/library/alpine:latest \
    /bin/sh -c "i=0; while [ \$i -lt 200 ]; do echo \$i > /tmp/burst-\$i; i=\$((i+1)); done; echo end > /tmp/last-$i; exit 3" \
    > "$WORK/$i.run" 2>&1 || true
  cp "$HOME_DIR/sandboxes/$n/state.json" "$WORK/$i.state" 2>/dev/null || echo '{}' > "$WORK/$i.state"
  "$BIN" activity show "$n" --json > "$WORK/$i.jsonl" 2>/dev/null || : > "$WORK/$i.jsonl"
  if "$BIN" activity verify "$n" >/dev/null 2>&1; then echo ok > "$WORK/$i.verify"; else echo bad > "$WORK/$i.verify"; fi
  "$BIN" rm -f "$n" >/dev/null 2>&1 || true
done

python3 - "$WORK" "$RUNS" "$(ks_mode)" <<'PY'
import json, os, sys
work, runs, mode = sys.argv[1], int(sys.argv[2]), sys.argv[3]
fail = []
def need(c, what):
    print(("PASS " if c else "FAIL ") + what)
    if not c: fail.append(what)
for i in range(1, runs + 1):
    st = json.load(open(os.path.join(work, f"{i}.state")))
    ev = [json.loads(l) for l in open(os.path.join(work, f"{i}.jsonl")) if l.strip()]
    last = [e for e in ev if e["kind"] == "fs.local.write" and f"/tmp/last-{i}" in e.get("paths", [])]
    bursts = sum(1 for e in ev if e["kind"] == "fs.local.write" and any("/tmp/burst-" in p for p in e.get("paths", [])))
    proc = any(e["kind"] == "sensor.start" and e.get("source") == "proc" for e in ev)
    need(proc and st.get("state") == "stopped" and st.get("exit_code") == 3,
         f"run {i}: proc sensor on, stopped with the workload's exit code ({st.get('state')}, {st.get('exit_code')})")
    need(bool(last), f"run {i}: the last write before exit is recorded (bursts recorded: {bursts}/200)")
    need(bursts == 200, f"run {i}: every burst write is recorded ({bursts}/200)")
    need(not any(e["kind"] in ("sensor.lost", "sensor.dead", "sensor.gap") for e in ev), f"run {i}: no loss, death or gap")
    need(open(os.path.join(work, f"{i}.verify")).read().strip() == "ok", f"run {i}: log chain intact")
print(f"mode: {mode}")
if fail:
    print(f"{len(fail)} FAILED:"); [print("  " + f) for f in fail]
sys.exit(1 if fail else 0)
PY
echo "PASS: the workload's last actions are recorded ($(ks_mode) mode, $RUNS runs)"
