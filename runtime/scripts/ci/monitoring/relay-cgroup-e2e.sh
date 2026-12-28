#!/usr/bin/env bash
# The relay, init and cgroups (fork init feat/init-wait-relay, design
# 2026-12-21 §4.1/§4.4; fork-init review rounds 2 and 3: R1, R2, S2).
# The guest init puts the workload under /sys/fs/cgroup/nanosb-workload, in a
# cgroup namespace rooted there (its processes in /init); init stays in the
# root cgroup and the relay in /nanosb-relay, and the sensor refuses writes to
# the root's cgroup.procs to everyone else. One sandbox per case, in the
# rootfs mode of NANOSB_OCI_ROOTFS:
#
#   view       the workload sees its namespace: /proc/self/cgroup is
#              0::/init, init is one level up (0::/..), the relay in
#              ../nanosb-relay; a fresh cgroup2 mount shows the namespace
#              root, where neither the relay's nor init's cgroup is reachable;
#              the relay's tick thread is SCHED_FIFO (round 4, T1, on every
#              boot); outside Docker mode neither cpu (user decision
#              2026-12-24, "cpu only with Docker": the relay then holds no
#              cpu.weight and runs on) nor memory and io are on for the
#              workload's cgroups (round 4, T3: Docker mode gets them all,
#              checked in toolchains-e2e)
#   move       the freeze-init-then-relay attack: two empty cgroups frozen
#              first, then init and the relay moved in: both moves are
#              refused (EPERM, proc.tamper cgroup_move denied); init and the
#              relay run on and the sandbox ends stopped (S2). Their
#              cgroup.freeze files are opened before the moves and written
#              through those fds after them (writes are checked at open
#              only, design §4.4 amendment 2026-12-23): the writes succeed
#              and freeze only the empty cgroups, so an fd opened before a
#              move gains nothing (the open of the relay's own
#              cgroup.freeze is refused: ksensor-tamper-e2e)
#   dind       docker:dind's own `dind` entrypoint helper succeeds inside the
#              namespace; dockerd (the image's own, not Docker mode) runs a
#              container whose cgroup nests under the namespace root
#              (/docker/<id>); without Docker mode the cpu controller is off,
#              so no cpu.max (Docker mode's --cpus: toolchains-e2e); the
#              relay runs on (R1, S2)
#   cgv1       mounting a cgroup v1 hierarchy (name=systemd): the kernel
#              refuses a new v1 hierarchy from a non-initial cgroup namespace,
#              and the relay runs on (R1)
#
# Usage: relay-cgroup-e2e.sh <nanosb binary>
set -euo pipefail
BIN="${1:?usage: relay-cgroup-e2e.sh <nanosb binary>}"
HERE="$(cd "$(dirname "$0")" && pwd)"
. "$HERE/lib-ksensor.sh"
HOME_DIR="${NANOSB_HOME:-$HOME/.nanosandbox}"
CASES="view move dind cgv1"
WORK="$(mktemp -d)"
cleanup() { for c in $CASES; do "$BIN" rm -f "relaycg-$c-$$" >/dev/null 2>&1 || true; done; rm -rf "$WORK"; }
trap cleanup EXIT

RELAY_PID='for p in /proc/[0-9]*; do case "$(tr "\0" " " < $p/cmdline 2>/dev/null)" in *exec-agent\ monitor*) echo ${p#/proc/};; esac; done'
img=docker.io/library/alpine:latest
name() { echo "relaycg-$1-$$"; }
collect() {
  local c="$1" n st
  n="$(name "$c")"
  st="$HOME_DIR/sandboxes/$n/state.json"
  for _ in $(seq 1 60); do grep -q '"state": *"\(error\|stopped\)"' "$st" 2>/dev/null && break; sleep 1; done
  cp "$st" "$WORK/$c.state" 2>/dev/null || echo '{}' > "$WORK/$c.state"
  "$BIN" activity show "$n" --json > "$WORK/$c.jsonl" 2>/dev/null || : > "$WORK/$c.jsonl"
  if "$BIN" activity verify "$n" >/dev/null 2>&1; then echo ok > "$WORK/$c.verify"; else echo bad > "$WORK/$c.verify"; fi
}
detached() {
  "$BIN" run --name "$(name "$1")" --exec --detach --run-as-root --memory "${3:-1024}" --timeout 600 "$2" \
    /bin/sh -c 'sleep 580' >/dev/null
  ks_wait_exec "$BIN" "$(name "$1")"
}
sh_in() { "$BIN" exec "$(name "$1")" --shell -- "$2" >> "$WORK/$1.out" 2>&1 || true; }
alive() { sh_in "$1" "[ -n \"\$($RELAY_PID)\" ] && echo relay-alive; echo init=\$(cat /proc/1/cgroup)"; }

detached view "$img"
sh_in view "R=\$($RELAY_PID); echo self=\$(cat /proc/self/cgroup); echo init=\$(cat /proc/1/cgroup);
  echo relay=\$(cat /proc/\$R/cgroup); mkdir -p /mnt/cg; mount -t cgroup2 cgroup2 /mnt/cg;
  ls /mnt/cg | grep -q nanosb-relay && echo relay-cg-visible || echo relay-cg-hidden;
  [ -e /mnt/cg/init ] && echo ns-root-has-init;
  for t in /proc/\$R/task/*; do [ \"\$(cat \$t/comm)\" = ctl-tick ] && echo tick-policy=\$(awk '{print \$41}' \$t/stat) tick-prio=\$(awk '{print \$40}' \$t/stat); done;
  echo controllers=\$(cat /sys/fs/cgroup/cgroup.controllers)"
ks_stop "$BIN" "$(name view)"
collect view

detached move "$img"
sh_in move "R=\$($RELAY_PID); mkdir -p /sys/fs/cgroup/fx /sys/fs/cgroup/fy;
  exec 3>/sys/fs/cgroup/fx/cgroup.freeze 4>/sys/fs/cgroup/fy/cgroup.freeze;
  echo 1 > /sys/fs/cgroup/fx/cgroup.freeze; echo 1 > /sys/fs/cgroup/fy/cgroup.freeze;
  (echo 1 > /sys/fs/cgroup/fx/cgroup.procs) 2>/dev/null && echo init-moved || echo init-refused;
  (echo \$R > /sys/fs/cgroup/fy/cgroup.procs) 2>/dev/null && echo relay-moved || echo relay-refused;
  echo 0 >&3 && echo 1 >&3 && echo 0 >&4 && echo 1 >&4 && echo early-fd-writes-ok;
  echo fx-procs=\$(wc -l < /sys/fs/cgroup/fx/cgroup.procs) fy-procs=\$(wc -l < /sys/fs/cgroup/fy/cgroup.procs)"
sleep 5
alive move
ks_stop "$BIN" "$(name move)"
collect move

detached dind docker.io/library/docker:27-dind 2048
sh_in dind "dind true >/dev/null 2>&1; echo dind-rc=\$?"
sh_in dind "(dockerd > /tmp/dockerd.log 2>&1 &); for i in \$(seq 1 60); do docker info >/dev/null 2>&1 && break; sleep 1; done;
  docker run -d --name c1 docker.io/library/alpine:latest sleep 60 >/tmp/run.log 2>&1 && echo container-up || { echo container-failed; tail -3 /tmp/run.log; tail -12 /tmp/dockerd.log; dmesg 2>/dev/null | grep -i overlay | tail -8; };
  ID=\$(docker inspect -f '{{.Id}}' c1 2>/dev/null); ls /sys/fs/cgroup/docker/\$ID/cgroup.procs >/dev/null 2>&1 && echo container-cg-nested;
  echo cpu-max=\$(cat /sys/fs/cgroup/docker/\$ID/cpu.max 2>/dev/null);
  P=\$(docker inspect -f '{{.State.Pid}}' c1 2>/dev/null); echo cpid-cg=\$(cat /proc/\$P/cgroup 2>/dev/null)"
sleep 2
alive dind
ks_stop "$BIN" "$(name dind)"
collect dind

detached cgv1 "$img"
sh_in cgv1 "R=\$($RELAY_PID); mkdir -p /tmp/cg1; mount -t cgroup -o none,name=systemd cgroup /tmp/cg1; echo mount=\$?;
  cat /proc/\$R/cgroup | tr '\n' ' '; echo"
sleep 3
alive cgv1
ks_stop "$BIN" "$(name cgv1)"
collect cgv1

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
    ok = open(os.path.join(work, f"{c}.verify")).read().strip() == "ok"
    return st, ev, ok
out = lambda c: open(os.path.join(work, f"{c}.out")).read()
failure = lambda ev: [e for e in ev if e["kind"] in ("sensor.dead", "sensor.gap", "coverage.missing")]

st, ev, ok = load("view")
o = out("view")
need("self=0::/init" in o, "view: the workload sits in /init of its namespace")
need("init=0::/.." in o, "view: init is in the root cgroup, one level above the namespace root")
need("relay=0::/../nanosb-relay" in o, "view: the relay is in /nanosb-relay")
need("relay-cg-hidden" in o and "ns-root-has-init" in o, "view: a fresh cgroup2 mount shows only the namespace")
need("tick-policy=1 tick-prio=1" in o, "view: the relay's tick thread is SCHED_FIFO 1")
ctrls = [l for l in o.splitlines() if l.startswith("controllers=")]
have = set(ctrls[0][len("controllers="):].split()) if ctrls else set()
need(bool(ctrls) and not ({"cpu", "memory", "io"} & have),
     f"view: cpu, memory and io are not enabled without Docker mode (their accounting costs every process; {ctrls[:1]})")
need(st.get("state") == "stopped" and not failure(ev) and ok, "view: stopped, no sensor failure, chain intact")

st, ev, ok = load("move")
o = out("move")
need("init-refused" in o and "relay-refused" in o, f"move: moving init and the relay into frozen cgroups is refused ({o.split()})")
need(sum(1 for e in ev if e["kind"] == "proc.tamper" and e.get("op") == "cgroup_move" and e.get("denied")) >= 2,
     "move: both refusals recorded (cgroup_move, denied)")
need("relay-alive" in o and "init=0::/.." in o, "move: the relay and init run on where they were")
need("early-fd-writes-ok" in o and "fx-procs=0 fy-procs=0" in o,
     "move: writes through cgroup.freeze fds opened before the moves succeed and freeze only the empty cgroups")
need(st.get("state") == "stopped" and not failure(ev) and ok, f"move: stopped, no sensor failure ({st.get('state')}, {[e.get('reason') for e in failure(ev)]})")

st, ev, ok = load("dind")
o = out("dind")
need("dind-rc=0" in o, "dind: the dind entrypoint helper succeeds inside the namespace")
need("container-up" in o, "dind: dockerd runs a container" + ("" if "container-up" in o else f" ({o[-1500:]!r})"))
need("container-cg-nested" in o and "cpid-cg=0::/docker/" in o, f"dind: the container's cgroup nests under the namespace root ({[l for l in o.splitlines() if 'cg' in l]})")
cpumax = [l for l in o.splitlines() if l.startswith("cpu-max=")]
need(cpumax == ["cpu-max="],
     f"dind: without Docker mode the cpu controller does not reach the container (no cpu.max: {cpumax})")
need("relay-alive" in o and not failure(ev), "dind: the relay runs on")
need(st.get("state") == "stopped" and ok, "dind: stopped, chain intact")

st, ev, ok = load("cgv1")
o = out("cgv1")
need("mount=0" not in o, "cgv1: a new cgroup v1 hierarchy cannot be mounted from the workload's namespace (the kernel refuses it)")
need("relay-alive" in o and st.get("state") == "stopped" and not failure(ev) and ok, "cgv1: the relay runs on")

print(f"mode: {mode}")
if fail:
    print(f"{len(fail)} FAILED:"); [print("  " + f) for f in fail]
sys.exit(1 if fail else 0)
PY
echo "PASS: relay, init and cgroups ($(ks_mode) mode)"
