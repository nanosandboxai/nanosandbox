#!/usr/bin/env bash
# What guest root can do against the relay and the guest init's drain (fork
# init feat/init-wait-relay, design 2026-12-21 §4.1/§4.4; review of the fork
# init, I1-I3). One sandbox per case, in the rootfs mode of NANOSB_OCI_ROOTFS:
#
#   cgroup     guest root moves the relay into a new cgroup v2 and writes
#              its cgroup.kill and cgroup.freeze: both writes are refused
#              (proc.tamper denied, target = the relay), and the relay, moved
#              out of its own cgroup, ends: sensor.dead, state error, exit 1 (I1)
#   oom        a write to the relay's oom_score_adj is refused and recorded;
#              the relay keeps -1000 and runs on (I1)
#   pid1       /proc/1/stat, status, cmdline and io stay readable and are not
#              recorded (ps, htop); /proc/1/environ, /proc/1/fd/* links,
#              /proc/1/mem and pidfd_getfd(pidfd(1)) are refused and recorded
#              (I3; review round 2)
#   background the workload leaves a background writer and exits 0: at the
#              end the guest init kills (SIGKILL) and reaps it before the
#              drain; its proc.exit is in the log, nothing of it after that,
#              the workload's last write is recorded, state stopped, exit 0
#              (I2)
#   reboot     the workload calls reboot(2) itself (busybox reboot -f), past
#              init's drain: no final heartbeat, so sensor.dead, state error,
#              exit 1 (I3)
#   exit122    the workload exits 122 after a full drain: state stopped, exit
#              122, no sensor.dead or coverage.missing (I3)
#
# Usage: relay-stop-e2e.sh <nanosb binary>
set -euo pipefail
BIN="${1:?usage: relay-stop-e2e.sh <nanosb binary>}"
HERE="$(cd "$(dirname "$0")" && pwd)"
. "$HERE/lib-ksensor.sh"
HOME_DIR="${NANOSB_HOME:-$HOME/.nanosandbox}"
CASES="cgroup oom pid1 background reboot exit122"
WORK="$(mktemp -d)"
cleanup() { for c in $CASES; do "$BIN" rm -f "relaystop-$c-$$" >/dev/null 2>&1 || true; done; rm -rf "$WORK"; }
trap cleanup EXIT

RELAY_PID='for p in /proc/[0-9]*; do case "$(tr "\0" " " < $p/cmdline 2>/dev/null)" in *exec-agent\ monitor*) echo ${p#/proc/};; esac; done'
img=docker.io/library/alpine:latest
name() { echo "relaystop-$1-$$"; }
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
detached() {
  "$BIN" run --name "$(name "$1")" --exec --detach --run-as-root --memory 1024 --timeout 300 "$2" \
    /bin/sh -c 'sleep 280' >/dev/null
  ks_wait_exec "$BIN" "$(name "$1")"
}

# cgroup: move the relay, then kill and freeze its cgroup in one go.
detached cgroup "$img"
"$BIN" exec "$(name cgroup)" --shell -- "R=\$($RELAY_PID); echo \$R > /agent/relay; mkdir -p /sys/fs/cgroup/x;
  echo \$R > /sys/fs/cgroup/x/cgroup.procs; echo 1 > /sys/fs/cgroup/x/cgroup.kill; echo 1 > /sys/fs/cgroup/x/cgroup.freeze" \
  > "$WORK/cgroup.out" 2>&1 || true
cp "$HOME_DIR/sandboxes/$(name cgroup)/agent/relay" "$WORK/cgroup.relay" 2>/dev/null || echo 0 > "$WORK/cgroup.relay"
collect cgroup

# oom: raise the relay's oom_score_adj.
detached oom "$img"
"$BIN" exec "$(name oom)" --shell -- "R=\$($RELAY_PID); echo \$R; echo 1000 > /proc/\$R/oom_score_adj; echo rc=\$?;
  echo adj=\$(cat /proc/\$R/oom_score_adj)" > "$WORK/oom.out" 2>&1 || true
sleep 3
"$BIN" exec "$(name oom)" --shell -- "[ -n \"\$($RELAY_PID)\" ] && echo relay-alive" >> "$WORK/oom.out" 2>&1 || true
ks_stop "$BIN" "$(name oom)"
collect oom

# pid1: ptrace-class access to init.
detached pid1 docker.io/library/python:3.12-alpine
"$BIN" exec "$(name pid1)" --shell -- 'for f in stat status cmdline io; do head -c 64 /proc/1/$f >/dev/null 2>&1 && echo "$f-read" || echo "$f-refused"; done
readlink /proc/1/fd/0 >/dev/null 2>&1 && echo fdlink-read || echo fdlink-refused
cat /proc/1/environ >/dev/null 2>&1 && echo environ-read || echo environ-refused
python3 - <<PY
import ctypes, os
libc = ctypes.CDLL(None, use_errno=True)
try:
    open("/proc/1/mem", "r+b"); print("mem-open")
except OSError as e:
    print("mem-refused", e.errno)
pfd = os.pidfd_open(1)
r = libc.syscall(438, pfd, 0, 0)
print("getfd", r, ctypes.get_errno())
PY' > "$WORK/pid1.out" 2>&1 || true
ks_stop "$BIN" "$(name pid1)"
collect pid1

# background: a writer the workload leaves behind.
"$BIN" run --name "$(name background)" --exec --memory 1024 --timeout 120 "$img" /bin/sh -c \
  '(i=0; while :; do echo $i > /tmp/bg-w; i=$((i+1)); sleep 0.01; done) & echo $! > /agent/bgpid; sleep 1; echo end > /tmp/last; exit 0' \
  > "$WORK/background.run" 2>&1 || true
cp "$HOME_DIR/sandboxes/$(name background)/agent/bgpid" "$WORK/background.bgpid" 2>/dev/null || echo 0 > "$WORK/background.bgpid"
collect background

# reboot: the workload reboots the VM itself.
"$BIN" run --name "$(name reboot)" --exec --memory 1024 --timeout 120 "$img" /bin/sh -c \
  'echo before > /tmp/before; reboot -f; sleep 30' > "$WORK/reboot.run" 2>&1 || true
collect reboot

# exit122: the workload's own exit code 122.
"$BIN" run --name "$(name exit122)" --exec --memory 1024 --timeout 120 "$img" /bin/sh -c \
  'echo x > /tmp/x; exit 122' > "$WORK/exit122.run" 2>&1 || true
collect exit122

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
def out(c):
    return open(os.path.join(work, f"{c}.out")).read()

st, ev, log, ok = load("cgroup")
relay = int(open(os.path.join(work, "cgroup.relay")).read().strip() or 0)
denied = [e for e in ev if e["kind"] == "proc.tamper" and e.get("denied") and e.get("op") == "protected_write"
          and e.get("target_pid") == relay]
need(len(denied) >= 1, f"cgroup: cgroup.kill / cgroup.freeze of the relay's cgroup refused and recorded ({len(denied)})")
dead = [e for e in ev if e["kind"] == "sensor.dead" and "moved out of its own cgroup" in str(e.get("error", ""))]
need(bool(dead), "cgroup: the relay ends when moved (sensor.dead names the move)")
need(st.get("state") == "error" and st.get("exit_code") == 1, f"cgroup: state error, exit 1 ({st.get('state')}, {st.get('exit_code')})")
need(not any(e["kind"] == "proc.exit" and e.get("pid") == relay and e.get("signal") == 9 for e in ev),
     "cgroup: the relay was not SIGKILLed")
need(ok, "cgroup: log chain intact")

st, ev, log, ok = load("oom")
o = out("oom")
need("adj=-1000" in o and "relay-alive" in o, f"oom: the relay keeps oom_score_adj -1000 and runs ({o.split()})")
need(any(e["kind"] == "proc.tamper" and e.get("denied") and e.get("op") == "protected_write" for e in ev),
     "oom: the write is refused and recorded")
need(ok, "oom: log chain intact")

st, ev, log, ok = load("pid1")
o = out("pid1")
need(all(f"{f}-read" in o for f in ("stat", "status", "cmdline", "io")), "pid1: /proc/1/stat, status, cmdline, io readable (ps, htop)")
need(not any(e["kind"] == "proc.tamper" and e.get("comm") == "head" for e in ev), "pid1: those reads are not recorded as tamper")
need("fdlink-refused" in o, "pid1: /proc/1/fd/* links refused")
need("environ-refused" in o, "pid1: /proc/1/environ refused")
need("mem-refused" in o, "pid1: /proc/1/mem refused")
need("getfd -1 1" in o, f"pid1: pidfd_getfd on PID 1 refused (EPERM) ({o.strip().splitlines()[-1:]})")
need(any(e["kind"] == "proc.tamper" and e.get("denied") and e.get("target_pid") == 1 for e in ev),
     "pid1: recorded as proc.tamper against PID 1")
need(ok, "pid1: log chain intact")

st, ev, log, ok = load("background")
bg = int(open(os.path.join(work, "background.bgpid")).read().strip() or 0)
exits = [e for e in ev if e["kind"] == "proc.exit" and e.get("pid") == bg]
need(bool(exits) and exits[-1].get("signal") == 9, f"background: the writer {bg} was SIGKILLed by init ({exits[-1:]})")
after = [e for e in ev if exits and e.get("pid") == bg and e["seq"] > exits[-1]["seq"]]
need(bool(exits) and not after, f"background: nothing of the writer after its exit ({len(after)})")
writes = [e for e in ev if e["kind"] == "fs.local.write" and e.get("pid") == bg]
need(len(writes) > 10, f"background: the writer's writes were recorded ({len(writes)})")
need(any(e["kind"] == "fs.local.write" and "/tmp/last" in e.get("paths", []) for e in ev), "background: the last write is recorded")
need(st.get("state") == "stopped" and st.get("exit_code") == 0, f"background: stopped, exit 0 ({st.get('state')}, {st.get('exit_code')})")
need(not any(e["kind"] in ("sensor.dead", "sensor.gap", "coverage.missing") for e in ev), "background: no sensor failure")
need(ok, "background: log chain intact")

st, ev, log, ok = load("reboot")
dead = [e for e in ev if e["kind"] == "sensor.dead" and "final drain" in str(e.get("reason", ""))]
need(bool(dead), f"reboot: sensor.dead for the VM's end without the final drain ({[e.get('reason') for e in ev if e['kind']=='sensor.dead']})")
need(st.get("state") == "error" and st.get("exit_code") == 1, f"reboot: state error, exit 1 ({st.get('state')}, {st.get('exit_code')})")
need("ended without the kernel sensor's final drain" in log, "reboot: the supervisor names it")
need(ok, "reboot: log chain intact")

st, ev, log, ok = load("exit122")
need(st.get("state") == "stopped" and st.get("exit_code") == 122, f"exit122: stopped with the workload's 122 ({st.get('state')}, {st.get('exit_code')})")
need(not any(e["kind"] in ("sensor.dead", "coverage.missing") for e in ev), "exit122: no false sensor.dead")
need(ok, "exit122: log chain intact")

print(f"mode: {mode}")
if fail:
    print(f"{len(fail)} FAILED:"); [print("  " + f) for f in fail]
sys.exit(1 if fail else 0)
PY
echo "PASS: relay stop routes ($(ks_mode) mode)"
