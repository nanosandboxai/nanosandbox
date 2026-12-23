#!/usr/bin/env bash
# Host-initiated stops keep the kernel sensor's last records (design
# 2026-12-21 §4.1; fork-init review m6). One sandbox per case, in the
# rootfs mode of NANOSB_OCI_ROOTFS; the workload writes every 50 ms:
#
#   graceful  `nanosb stop`: the host sends Stop, the guest init ends the
#             workload (SIGTERM) and drains the relay itself: the relay's
#             final heartbeat arrives, the VM ends on its own within the
#             bound, no sensor.gap, state stopped
#   restart   an in-place restart (protocol `restart`): the same before the
#             VM boots again; the new boot's relay runs
#   timeout   the sandbox's timeout: the host sends Drain and waits for the
#             final heartbeat before it kills the VM; no sensor.gap
#   second    a workload that ignores SIGTERM, `nanosb stop` twice: the
#             second stop is a forced one (Drain, final heartbeat, kill)
#   rebootterm a workload that reboots on SIGTERM (`trap 'reboot -f' TERM`):
#             the graceful stop ends the VM past init's drain, so no final
#             heartbeat: sensor.dead "the VM ended during a graceful stop
#             without the final drain", state error, exit 1
#   init122   a relay whose main loop hangs (test hook `hang`) and a graceful
#             stop before the host's heartbeat gap: init's drain gets no
#             answer and init stops the VM (122): sensor.dead "the guest init
#             stopped the VM during a graceful stop", state error
#   nodrain   a relay that stops answering (test hook `hang`) and a timeout
#             before the heartbeat gap: no final heartbeat within 2 s, so an
#             explicit sensor.gap "stopped by the host before the final drain"
#
# Needs RELAY_TEST_AGENTS (a directory with exec-agent.hang) for `nodrain`.
# Usage: host-stop-e2e.sh <nanosb binary>
set -euo pipefail
BIN="${1:?usage: host-stop-e2e.sh <nanosb binary>}"
HERE="$(cd "$(dirname "$0")" && pwd)"
. "$HERE/lib-ksensor.sh"
HOME_DIR="${NANOSB_HOME:-$HOME/.nanosandbox}"
AGENTS="${RELAY_TEST_AGENTS:?RELAY_TEST_AGENTS must name a directory with exec-agent.hang}"
CASES="graceful restart timeout second rebootterm init122 nodrain"
WORK="$(mktemp -d)"
cleanup() { for c in $CASES; do "$BIN" rm -f "hoststop-$c-$$" >/dev/null 2>&1 || true; done; rm -rf "$WORK"; }
trap cleanup EXIT

img=docker.io/library/alpine:latest
name() { echo "hoststop-$1-$$"; }
LOOP='i=0; while :; do echo $i > /tmp/w; i=$((i+1)); sleep 0.05; done'
collect() {
  local c="$1" n st
  n="$(name "$c")"
  st="$HOME_DIR/sandboxes/$n/state.json"
  for _ in $(seq 1 60); do grep -q '"state": *"\(error\|stopped\)"' "$st" 2>/dev/null && break; sleep 1; done
  cp "$st" "$WORK/$c.state" 2>/dev/null || echo '{}' > "$WORK/$c.state"
  sed 's/\x1b\[[0-9;]*m//g' "$HOME_DIR/sandboxes/$n/logs/supervisor.log" > "$WORK/$c.log" 2>/dev/null || true
  "$BIN" activity show "$n" --json > "$WORK/$c.jsonl" 2>/dev/null || : > "$WORK/$c.jsonl"
  if "$BIN" activity verify "$n" >/dev/null 2>&1; then echo ok > "$WORK/$c.verify"; else echo bad > "$WORK/$c.verify"; fi
}
start() { # case workload [timeout]
  "$BIN" run --name "$(name "$1")" --exec --detach --memory 1024 --timeout "${3:-300}" "$img" /bin/sh -c "$2" >/dev/null
  ks_wait_exec "$BIN" "$(name "$1")"
}

start graceful "$LOOP"
sleep 2
s=$(date +%s); "$BIN" stop "$(name graceful)" >/dev/null 2>&1 || true; echo $(( $(date +%s) - s )) > "$WORK/graceful.took"
collect graceful

start restart "$LOOP"
sleep 2
# An in-place restart (protocol `restart` on the supervisor's control socket,
# as the SDKs send it; `nanosb restart` without the runtime helper respawns).
python3 -I - "$HOME_DIR/sandboxes/$(name restart)/control.sock" > "$WORK/restart.out" 2>&1 <<'PY' || true
import json, socket, sys
s = socket.socket(socket.AF_UNIX); s.connect(sys.argv[1]); s.settimeout(90); f = s.makefile("rw")
f.write(json.dumps({"type": "hello", "client": "host-stop-e2e", "sdk_version": "0",
                    "protocol_min": "1.0.0", "protocol_max": "9.0.0"}) + "\n"); f.flush()
print(f.readline().strip())
f.write(json.dumps({"type": "restart"}) + "\n"); f.flush()
print(f.readline().strip())
PY
ks_wait_exec "$BIN" "$(name restart)"
sleep 3
ks_stop "$BIN" "$(name restart)"
collect restart

"$BIN" run --name "$(name timeout)" --exec --memory 1024 --timeout 6 "$img" /bin/sh -c "$LOOP" >/dev/null 2>&1 || true
collect timeout

start second "trap '' TERM; $LOOP"
sleep 2
("$BIN" stop "$(name second)" >/dev/null 2>&1 || true) &
sleep 0.5
"$BIN" stop "$(name second)" >/dev/null 2>&1 || true
wait
collect second

start rebootterm "trap 'reboot -f' TERM; $LOOP"
sleep 2
"$BIN" stop "$(name rebootterm)" >/dev/null 2>&1 || true
collect rebootterm

mkdir -p "$WORK/bin-hang"; cp "$AGENTS/exec-agent.hang" "$WORK/bin-hang/exec-agent"
NANOSB_GUEST_BIN_DIR="$WORK/bin-hang" start init122 "$LOOP"
# The hook hangs the relay's main loop 10 s after its first heartbeat (ticks
# go on); stop 1 s later, well before the host's 6 s gap.
t0=""
for _ in $(seq 1 60); do
  t0=$("$BIN" activity show "$(name init122)" --json 2>/dev/null | python3 -c '
import json, sys, datetime
for l in sys.stdin:
    e = json.loads(l)
    if e["kind"] == "sensor.start" and e.get("source") == "proc":
        print(datetime.datetime.fromisoformat(e["ts"].replace("Z", "+00:00")).timestamp()); break')
  [ -n "$t0" ] && break
  sleep 0.5
done
# Stop 10.5 s after the relay's first heartbeat: its main loop has just hung.
python3 -c "import time; time.sleep(max(0.0, $t0 + 10.5 - time.time()))"
"$BIN" stop "$(name init122)" >/dev/null 2>&1 || true
collect init122

NANOSB_GUEST_BIN_DIR="$WORK/bin-hang" "$BIN" run --name "$(name nodrain)" --exec --memory 1024 --timeout 13 "$img" \
  /bin/sh -c "$LOOP" >/dev/null 2>&1 || true
collect nodrain

python3 - "$WORK" "$(ks_mode)" <<'PY'
import json, os, sys
work, mode = sys.argv[1:3]
fail = []
def need(c, what):
    print(("PASS " if c else "FAIL ") + what)
    if not c: fail.append(what)
def load(c):
    st = json.load(open(os.path.join(work, f"{c}.state")))
    ev = [json.loads(l) for l in open(os.path.join(work, f"{c}.jsonl")) if l.strip()]
    log = open(os.path.join(work, f"{c}.log")).read()
    ok = open(os.path.join(work, f"{c}.verify")).read().strip() == "ok"
    return st, ev, log, ok
gaps = lambda ev: [e for e in ev if e["kind"] in ("sensor.gap", "sensor.dead", "coverage.missing") and e.get("source") == "proc"]

st, ev, log, ok = load("graceful")
took = int(open(os.path.join(work, "graceful.took")).read())
need("graceful stop: ending the workload" in log, "graceful: the guest init ended the workload")
need("relay drained (final heartbeat)" in log, "graceful: the relay's final heartbeat arrived")
need(took <= 15, f"graceful: `nanosb stop` returned in {took} s (bound 12 s + teardown)")
need(any(e["kind"] == "proc.exit" and e.get("signal") == 15 for e in ev), "graceful: the workload ended by SIGTERM")
need(st.get("state") == "stopped" and not gaps(ev), f"graceful: stopped, no sensor gap ({st.get('state')}, {[e.get('reason') for e in gaps(ev)]})")
need(ok, "graceful: log chain intact")

st, ev, log, ok = load("restart")
need(log.count("graceful stop: ending the workload") >= 1 and log.count("relay drained (final heartbeat)") >= 2,
     "restart: drained before the reboot, and again at the final stop")
need(sum(1 for e in ev if e["kind"] == "sensor.start" and e.get("source") == "proc") >= 2, "restart: the new boot's relay runs")
need(st.get("state") == "stopped" and not gaps(ev), f"restart: stopped, no sensor gap ({[e.get('reason') for e in gaps(ev)]})")
need(ok, "restart: log chain intact")

st, ev, log, ok = load("timeout")
need("timed out after 6s" in log and "relay drained (final heartbeat)" in log, "timeout: Drain answered before the kill")
need(st.get("state") == "stopped" and not gaps(ev), f"timeout: stopped, no sensor gap ({[e.get('reason') for e in gaps(ev)]})")
need(ok, "timeout: log chain intact")

st, ev, log, ok = load("second")
need("relay drained (final heartbeat)" in log, "second: the forced stop drained the relay")
need(not any(e["kind"] == "proc.exit" and e.get("signal") == 15 for e in ev), "second: the workload ignored SIGTERM")
need(st.get("state") == "stopped" and not gaps(ev), f"second: stopped, no sensor gap ({[e.get('reason') for e in gaps(ev)]})")
need(ok, "second: log chain intact")

st, ev, log, ok = load("rebootterm")
need(any(e["kind"] == "sensor.dead" and "graceful stop without the final drain" in str(e.get("reason")) for e in ev),
     f"rebootterm: sensor.dead for the VM's end without the final drain ({[e.get('reason') for e in gaps(ev)]})")
need(st.get("state") == "error" and st.get("exit_code") == 1, f"rebootterm: state error, exit 1 ({st.get('state')}, {st.get('exit_code')})")
need(ok, "rebootterm: log chain intact")

st, ev, log, ok = load("init122")
need(any(e["kind"] == "sensor.dead" and "guest init stopped the VM during a graceful stop" in str(e.get("reason")) for e in ev),
     f"init122: sensor.dead for init's 122 during the stop ({[e.get('reason') for e in gaps(ev)]})")
need(st.get("state") == "error" and st.get("exit_code") == 1, f"init122: state error, exit 1 ({st.get('state')}, {st.get('exit_code')})")
need(ok, "init122: log chain intact")

st, ev, log, ok = load("nodrain")
g = [e for e in ev if e["kind"] == "sensor.gap" and e.get("reason") == "stopped by the host before the final drain"]
need(bool(g), f"nodrain: an explicit sensor.gap for the missing drain ({[(e['kind'], e.get('reason')) for e in gaps(ev)]})")
need("timed out after 13s" in log, "nodrain: the timeout came before the heartbeat gap")
need(ok, "nodrain: log chain intact")

print(f"mode: {mode}")
if fail:
    print(f"{len(fail)} FAILED:"); [print("  " + f) for f in fail]
sys.exit(1 if fail else 0)
PY
echo "PASS: host stops keep the sensor's last records ($(ks_mode) mode)"
