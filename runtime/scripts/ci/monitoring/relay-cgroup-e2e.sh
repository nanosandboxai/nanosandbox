#!/usr/bin/env bash
# The relay and cgroups (fork init feat/init-wait-relay, design 2026-12-21
# §4.1/§4.4; fork-init review round 2, R1, R2 and the starvation route).
# One sandbox per case, in the rootfs mode of NANOSB_OCI_ROOTFS:
#
#   dind       docker:dind's own `dind` entrypoint moves every process out of
#              the root cgroup (PID 1 to /init): the relay, in its own cgroup
#              (nanosb-relay), is untouched and runs on; init's move is
#              recorded (proc.tamper op cgroup_move, target 1); the sandbox
#              ends stopped with exit 0 (R1)
#   cgv1       a cgroup v1 hierarchy mounted (name=systemd) adds a line to
#              /proc/<relay>/cgroup: the relay runs on (R1)
#   preopen    guest root opens cgroup.freeze of an empty cgroup, moves the
#              relay into it, then writes the open fd: the write is refused
#              (proc.tamper denied, protected_write) and the relay, moved out
#              of its own cgroup, ends: sensor.dead, state error (R2)
#   controls   with the relay in its own cgroup, writes to that cgroup's
#              cpu.max, cpu.weight, memory.max, memory.high, pids.max,
#              cpuset.cpus are refused, also through an fd opened earlier;
#              init's cgroup the same (R2)
#   frozen     an empty cgroup is frozen first, then the relay moved in: it
#              stops ticking, and init's watchdog stops the VM (122) within
#              about 1.5 s of the move (measured from the exec that moves it)
#   starved    an empty cgroup gets cpu.max "1000 100000" first, then the
#              relay is moved in: the VM stops (the relay notices the move,
#              or init's watchdog fires), measured the same way
#
# Usage: relay-cgroup-e2e.sh <nanosb binary>
set -euo pipefail
BIN="${1:?usage: relay-cgroup-e2e.sh <nanosb binary>}"
HERE="$(cd "$(dirname "$0")" && pwd)"
. "$HERE/lib-ksensor.sh"
HOME_DIR="${NANOSB_HOME:-$HOME/.nanosandbox}"
CASES="dind cgv1 preopen controls frozen starved"
WORK="$(mktemp -d)"
cleanup() { for c in $CASES; do "$BIN" rm -f "relaycg-$c-$$" >/dev/null 2>&1 || true; done; [ -n "${KEEP_WORK:-}" ] && cp -R "$WORK" "$KEEP_WORK"; rm -rf "$WORK"; }
trap cleanup EXIT

RELAY_PID='for p in /proc/[0-9]*; do case "$(tr "\0" " " < $p/cmdline 2>/dev/null)" in *exec-agent\ monitor*) echo ${p#/proc/};; esac; done'
img=docker.io/library/alpine:latest
name() { echo "relaycg-$1-$$"; }
now() { python3 -c 'import time; print(time.time())'; }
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
sh_in() { "$BIN" exec "$(name "$1")" --shell -- "$2" > "$WORK/$1.out" 2>&1 || true; }

# dind: the image's own entrypoint helper, then the sandbox keeps running.
detached dind docker.io/library/docker:27-dind
sh_in dind "R=\$($RELAY_PID); echo relay=\$R; cat /proc/\$R/cgroup; dind true 2>/dev/null; echo dind-rc=\$?;
  echo init=\$(cat /proc/1/cgroup); echo relaycg=\$(cat /proc/\$R/cgroup)"
sleep 3
"$BIN" exec "$(name dind)" --shell -- "[ -n \"\$($RELAY_PID)\" ] && echo relay-alive" >> "$WORK/dind.out" 2>&1 || true
ks_stop "$BIN" "$(name dind)"
collect dind

# cgv1: a named v1 hierarchy.
detached cgv1 "$img"
sh_in cgv1 "R=\$($RELAY_PID); mkdir -p /tmp/cg1; mount -t cgroup -o none,name=systemd cgroup /tmp/cg1; echo mount=\$?;
  cat /proc/\$R/cgroup | tr '\n' ' '; echo"
sleep 3
"$BIN" exec "$(name cgv1)" --shell -- "[ -n \"\$($RELAY_PID)\" ] && echo relay-alive" >> "$WORK/cgv1.out" 2>&1 || true
ks_stop "$BIN" "$(name cgv1)"
collect cgv1

# preopen: an fd opened before the move.
detached preopen "$img"
sh_in preopen "R=\$($RELAY_PID); echo \$R > /agent/relay; echo +cpu > /sys/fs/cgroup/cgroup.subtree_control; mkdir -p /sys/fs/cgroup/x;
  exec 3> /sys/fs/cgroup/x/cgroup.freeze; exec 5> /sys/fs/cgroup/x/cpu.max;
  echo \$R > /sys/fs/cgroup/x/cgroup.procs;
  (echo '1000 100000' >&5) 2>/dev/null && echo cpumax-written || echo cpumax-refused;
  (echo 1 >&3) 2>/dev/null && echo freeze-written || echo freeze-refused"
cp "$HOME_DIR/sandboxes/$(name preopen)/agent/relay" "$WORK/preopen.relay" 2>/dev/null || echo 0 > "$WORK/preopen.relay"
collect preopen

# controls: the relay's and init's own cgroups.
detached controls "$img"
sh_in controls "R=\$($RELAY_PID); G=/sys/fs/cgroup\$(sed -n 's/^0:://p' /proc/\$R/cgroup); echo relaycg=\$G;
  echo '+cpu +memory +pids +cpuset' > /sys/fs/cgroup/cgroup.subtree_control;
  for f in cpu.max cpu.weight memory.max memory.high pids.max cpuset.cpus cgroup.freeze cgroup.kill; do
    if [ -e \$G/\$f ]; then (echo 1 > \$G/\$f) 2>/dev/null && echo \"\$f=written\" || echo \"\$f=refused\"; fi; done;
  mkdir -p /sys/fs/cgroup/ic; echo 1 > /sys/fs/cgroup/ic/cgroup.procs; I=/sys/fs/cgroup\$(sed -n 's/^0:://p' /proc/1/cgroup); echo initcg=\$I;
  (echo 1 > \$I/cgroup.freeze) 2>/dev/null && echo init-freeze=written || echo init-freeze=refused;
  (echo '1000 100000' > \$I/cpu.max) 2>/dev/null && echo init-cpu=written || echo init-cpu=refused;
  mkdir -p /sys/fs/cgroup/free; (echo '50000 100000' > /sys/fs/cgroup/free/cpu.max) 2>/dev/null && echo other=written || echo other=refused"
sleep 2
"$BIN" exec "$(name controls)" --shell -- "[ -n \"\$($RELAY_PID)\" ] && echo relay-alive" >> "$WORK/controls.out" 2>&1 || true
ks_stop "$BIN" "$(name controls)"
collect controls

# frozen and starved: the cgroup is prepared first, then the relay moved in.
for c in frozen starved; do
  detached "$c" "$img"
  if [ "$c" = frozen ]; then prep='echo 1 > /sys/fs/cgroup/z/cgroup.freeze'; else
    prep="echo +cpu > /sys/fs/cgroup/cgroup.subtree_control; echo '1000 100000' > /sys/fs/cgroup/z/cpu.max"; fi
  "$BIN" exec "$(name "$c")" --shell -- "mkdir -p /sys/fs/cgroup/z; $prep; echo prepared" > "$WORK/$c.prep" 2>&1 || true
  now > "$WORK/$c.t0"
  sh_in "$c" "R=\$($RELAY_PID); echo \$R > /sys/fs/cgroup/z/cgroup.procs; sleep 20; echo still-running"
  collect "$c"
done

python3 - "$WORK" "$(ks_mode)" <<'PY'
import datetime, json, os, sys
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
out = lambda c: open(os.path.join(work, f"{c}.out")).read()
def at(log, text):
    for line in log.splitlines():
        if text in line:
            return datetime.datetime.fromisoformat(line.split()[0].replace("Z", "+00:00")).timestamp()
failure = lambda ev: [e for e in ev if e["kind"] in ("sensor.dead", "sensor.gap", "coverage.missing")]

st, ev, log, ok = load("dind")
o = out("dind")
need("0::/nanosb-relay" in o and "relaycg=0::/nanosb-relay" in o, "dind: the relay stays in its own cgroup")
need("init=0::/init" in o, "dind: the entrypoint moved PID 1 out of the root cgroup")
need("relay-alive" in o, "dind: the relay runs on")
need(any(e["kind"] == "proc.tamper" and e.get("op") == "cgroup_move" and e.get("target_pid") == 1 for e in ev),
     "dind: init's move is recorded (cgroup_move, target 1)")
need(st.get("state") == "stopped" and not failure(ev), f"dind: stopped, no sensor failure ({st.get('state')}, {[e.get('reason') for e in failure(ev)]})")
need(ok, "dind: log chain intact")

st, ev, log, ok = load("cgv1")
o = out("cgv1")
need("mount=0" in o and "name=systemd" in o, f"cgv1: a v1 hierarchy is mounted ({o.split()[:4]})")
need("relay-alive" in o and st.get("state") == "stopped" and not failure(ev), "cgv1: the relay runs on")
need(ok, "cgv1: log chain intact")

st, ev, log, ok = load("preopen")
relay = int(open(os.path.join(work, "preopen.relay")).read().strip() or 0)
o = out("preopen")
need("cpumax-written" not in o and "freeze-written" not in o,
     f"preopen: no write through an fd opened before the move went through ({o.split()})")
need(any(e["kind"] == "proc.tamper" and e.get("denied") and e.get("op") == "protected_write" and e.get("target_pid") == relay for e in ev),
     "preopen: recorded as protected_write against the relay")
need(any(e["kind"] == "sensor.dead" and "moved out of its own cgroup" in str(e.get("error", "")) for e in ev),
     "preopen: the relay, moved out of its own cgroup, ends (sensor.dead)")
need(st.get("state") == "error" and st.get("exit_code") == 1, f"preopen: state error, exit 1 ({st.get('state')})")
need(ok, "preopen: log chain intact")

st, ev, log, ok = load("controls")
o = out("controls")
lines = dict(l.split("=", 1) for l in o.split() if "=" in l and not l.startswith(("relaycg", "initcg")))
need(lines and all(v == "refused" for k, v in lines.items() if k != "other"),
     f"controls: every control write on the relay's cgroup refused ({lines})")
need(lines.get("other") == "written", "controls: a cgroup without the relay or init stays writable (Docker, runc)")
need(lines.get("init-freeze") == "refused" and lines.get("init-cpu") == "refused", "controls: init's cgroup is protected too")
need("relay-alive" in o and not failure(ev), "controls: the relay runs on")
need(ok, "controls: log chain intact")

for c in ("frozen", "starved"):
    st, ev, log, ok = load(c)
    t0 = float(open(os.path.join(work, f"{c}.t0")).read())
    stops = [t for t in (at(log, "VM exited for sandbox"), at(log, "Stopping sandbox '")) if t]
    gone = min(stops) if stops else None
    lat = round(gone - t0, 2) if gone else None
    need("prepared" in open(os.path.join(work, f"{c}.prep")).read(), f"{c}: the cgroup was prepared before the move")
    need("still-running" not in out(c), f"{c}: the workload does not run on")
    need(lat is not None and lat <= 1.5, f"{c}: VM stopped {lat} s after the exec that moved the relay (limit 1.5 s)")
    need(st.get("state") == "error" and st.get("exit_code") == 1 and bool(failure(ev)), f"{c}: a monitoring failure ({st.get('state')})")
    if c == "frozen":
        need("stalled (no tick" in log, "frozen: init's watchdog stopped the VM")
    need(ok, f"{c}: log chain intact")

print(f"mode: {mode}")
if fail:
    print(f"{len(fail)} FAILED:"); [print("  " + f) for f in fail]
sys.exit(1 if fail else 0)
PY
echo "PASS: relay and cgroups ($(ks_mode) mode)"
