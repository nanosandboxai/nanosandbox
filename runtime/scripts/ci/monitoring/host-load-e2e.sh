#!/usr/bin/env bash
# No false monitoring stop under host load (fork-init review round 3, S3):
# every host core is kept busy (2 busy loops per core, started here and
# stopped here by PID) while a 2-vCPU sandbox runs a busy workload for
# HOST_LOAD_SECS (default 300). The guest init's watchdog (about 2.5 s
# without a relay tick) and the host's heartbeat gap (6 s) must not fire:
# the sandbox is still running at the end, with no sensor.dead, sensor.gap
# or coverage.missing, and a normal stop ends it stopped.
# Runs in the rootfs mode of NANOSB_OCI_ROOTFS.
#
# Usage: host-load-e2e.sh <nanosb binary>
set -euo pipefail
BIN="${1:?usage: host-load-e2e.sh <nanosb binary>}"
HERE="$(cd "$(dirname "$0")" && pwd)"
. "$HERE/lib-ksensor.sh"
HOME_DIR="${NANOSB_HOME:-$HOME/.nanosandbox}"
SECS="${HOST_LOAD_SECS:-300}"
NAME="hostload-$$"
WORK="$(mktemp -d)"
LOAD_PIDS=""
cleanup() {
  for p in $LOAD_PIDS; do kill "$p" 2>/dev/null || true; done
  "$BIN" rm -f "$NAME" >/dev/null 2>&1 || true
  rm -rf "$WORK"
}
trap cleanup EXIT

cores="$(sysctl -n hw.ncpu 2>/dev/null || nproc)"
"$BIN" run --name "$NAME" --exec --detach --cpus 2 --memory 1024 --timeout $((SECS + 300)) docker.io/library/alpine:latest \
  /bin/sh -c 'i=0; while :; do echo $i > /tmp/w; i=$((i+1)); done & while :; do :; done' >/dev/null
ks_wait_exec "$BIN" "$NAME"
for _ in $(seq 1 $((cores * 2))); do
  ( while :; do :; done ) &
  LOAD_PIDS="$LOAD_PIDS $!"
done
echo "host load: $((cores * 2)) busy loops on $cores cores for ${SECS}s"
end=$(( $(date +%s) + SECS ))
alive=yes
while [ "$(date +%s)" -lt "$end" ]; do
  grep -q '"state": *"running"' "$HOME_DIR/sandboxes/$NAME/state.json" || { alive=no; break; }
  sleep 5
done
for p in $LOAD_PIDS; do kill "$p" 2>/dev/null || true; done
LOAD_PIDS=""
echo "$alive" > "$WORK/alive"
ks_stop "$BIN" "$NAME"
cp "$HOME_DIR/sandboxes/$NAME/state.json" "$WORK/state"
"$BIN" activity show "$NAME" --json > "$WORK/events.jsonl" 2>/dev/null || :
sed 's/\x1b\[[0-9;]*m//g' "$HOME_DIR/sandboxes/$NAME/logs/supervisor.log" > "$WORK/log" 2>/dev/null || true
if "$BIN" activity verify "$NAME" >/dev/null 2>&1; then echo ok > "$WORK/verify"; else echo bad > "$WORK/verify"; fi

python3 - "$WORK" "$SECS" "$(ks_mode)" <<'PY'
import json, os, sys
work, secs, mode = sys.argv[1], sys.argv[2], sys.argv[3]
fail = []
def need(c, what):
    print(("PASS " if c else "FAIL ") + what)
    if not c: fail.append(what)
st = json.load(open(os.path.join(work, "state")))
ev = [json.loads(l) for l in open(os.path.join(work, "events.jsonl")) if l.strip()]
log = open(os.path.join(work, "log")).read()
bad = [e for e in ev if e["kind"] in ("sensor.dead", "sensor.gap", "coverage.missing") and e.get("source") == "proc"]
need(open(os.path.join(work, "alive")).read().strip() == "yes", f"the sandbox ran for {secs} s with every host core busy")
need("stalled (no tick" not in log and "stopped by the guest init" not in log, "no watchdog stop (no false 122)")
need(not bad, f"no proc sensor failure ({[e.get('reason') for e in bad]})")
need(st.get("state") == "stopped", f"a normal stop ends it stopped ({st.get('state')})")
need(open(os.path.join(work, "verify")).read().strip() == "ok", "log chain intact")
print(f"mode: {mode}")
if fail:
    print(f"{len(fail)} FAILED:"); [print("  " + f) for f in fail]
sys.exit(1 if fail else 0)
PY
echo "PASS: no false stop under host load ($(ks_mode) mode)"
