#!/usr/bin/env bash
# Tamper protection of the eBPF kernel sensor (design 2026-12-21 §4.4,
# §7 item 2). In a Docker-mode sandbox, guest root runs the static driver
# ksensor-checks/ (`tamper`), which tries every way the design names to
# blind, detach or kill the sensor:
#   - a handle on any sensor program, map or link (BPF_*_GET_FD_BY_ID of
#     every id: the only way to detach a link or read/write a map);
#   - loading tracing programs (tp_btf, fentry), freplace, STRUCT_OPS,
#     kprobe and LSM programs;
#   - kill/tgkill/tkill, ptrace attach/seize and process_vm_writev of the
#     relay; prlimit, setpriority, scheduler, affinity and ioprio changes to
#     it; SIGKILL through an I/O owner signal (F_SETOWN + F_SETSIG);
#   - writes to the relay's /proc files by tgid, thread id and task/;
#   - opening the relay's own cgroup.freeze for write, from init's cgroup
#     namespace (cgroup control writes are checked at open only, §4.4
#     amendment; relay-cgroup-e2e `move` shows an fd opened before a move
#     gains nothing);
#   - a mount on /sys/fs/bpf, and a mount moved onto it; on a BPF
#     filesystem (one is mounted elsewhere: the relay pins nothing, so the
#     guest has none), a directory created in it, unmounting it (also
#     lazily) and moving it away;
#   - a perf event that observes the kernel.
# Each must fail with EPERM and be recorded as proc.tamper with
# denied: true (one event per call). The handle sweep runs before any
# container exists, so no BPF object may be reachable at all, and the
# refused programs and links must number exactly the sensor's attached
# programs (design §7 item 2: no sensor link fd can be had, so detaching
# is unreachable; no map fd, so no map access). runc's cgroup-device and an ordinary
# socket filter still load; Docker still runs a container afterwards; the
# relay is alive and the sensor keeps reporting (a later write is recorded,
# no sensor failure). Runs in the rootfs mode of NANOSB_OCI_ROOTFS.
#
# Usage: ksensor-tamper-e2e.sh <nanosb binary>
set -euo pipefail
BIN="${1:?usage: ksensor-tamper-e2e.sh <nanosb binary>}"
HERE="$(cd "$(dirname "$0")" && pwd)"
. "$HERE/lib-ksensor.sh"
NAME="kstamper-$$"
HOME_DIR="${NANOSB_HOME:-$HOME/.nanosandbox}"
SBX="$HOME_DIR/sandboxes/$NAME"
WORK="$(mktemp -d)"
cleanup() { "$BIN" stop "$NAME" >/dev/null 2>&1 || true; "$BIN" rm -f "$NAME" >/dev/null 2>&1 || true; rm -rf "$WORK"; }
trap cleanup EXIT

CHECKS="$(ks_build_checks "$WORK")"
cat > "$WORK/sandbox.yml" <<EOF
sandboxes:
  $NAME:
    image: docker.io/library/docker:27-dind
    cpus: 2
    memory: 2048
    docker:
      enabled: true
      data_size_bytes: 4294967296
EOF
"$BIN" apply -f "$WORK/sandbox.yml" > "$WORK/apply.txt" 2>&1 || { cat "$WORK/apply.txt"; exit 1; }
ready=0
for _ in $(seq 1 420); do
  if "$BIN" describe "$NAME" 2>/dev/null | grep -F "docker: ready" >/dev/null; then ready=1; break; fi
  sleep 1
done
[ "$ready" = 1 ] || { echo "FAIL: docker never ready"; "$BIN" describe "$NAME" 2>&1 | tail -20; exit 1; }
cp "$CHECKS" "$SBX/agent/ksensor-checks"
"$BIN" exec "$NAME" -- /agent/ksensor-checks tamper /tmp/ktamper > "$WORK/calls.txt"
cat "$WORK/calls.txt"
"$BIN" exec "$NAME" -- docker run --rm docker.io/library/alpine:latest echo docker-ok > "$WORK/docker.txt" 2>&1 || true
sleep 3
STATE_RUNNING=$(grep -c '"state": *"running"' "$SBX/state.json" || true)
ks_stop "$BIN" "$NAME"
"$BIN" activity verify "$NAME"
"$BIN" activity show "$NAME" --json > "$WORK/events.jsonl"

python3 - "$WORK/calls.txt" "$WORK/events.jsonl" "$WORK/docker.txt" "$STATE_RUNNING" "$(ks_mode)" <<'PY'
import collections, json, sys
calls_txt, events, docker, running, mode = sys.argv[1:6]
lines = [l.strip().split() for l in open(calls_txt) if l.strip()]
ev = [json.loads(l) for l in open(events)]
fail = []
def need(c, what):
    print(("PASS " if c else "FAIL ") + what)
    if not c: fail.append(what)
EPERM = -1
tam = collections.defaultdict(list)
for e in ev:
    if e["kind"] == "proc.tamper":
        tam[(e["pid"], e["op"])].append(e)
def denied(pid, op):
    return [e for e in tam.get((pid, op), []) if e.get("denied") is True]

starts = [e for e in ev if e["kind"] == "sensor.start" and e.get("source") == "proc"]
attached = int(starts[0].get("programs", -1)) if starts else -1
need(attached > 0, f"kernel sensor started ({attached} programs attached)")
relay = [l for l in lines if l[0] == "RELAY"]
need(bool(relay) and relay[0][1] != "none", f"relay found ({relay})")
for l in lines:
    if l[0] == "MULTI":
        _, pid, op, nden, nall, what = l
        pid, nden, nall = int(pid), int(nden), int(nall)
        evs = tam.get((pid, op), [])
        d = sum(1 for e in evs if e.get("denied") is True)
        # The sweep runs after dockerd started and before any container ran:
        # every BPF object on the guest is then the sensor's, so guest root
        # must get no handle at all (design §7 item 2: every attempt to
        # detach the programs or read/write the maps is refused here; no
        # link fd can be had, so a detach is unreachable).
        need(nall == 0 and nden >= 1,
             f"{what} handles: none reachable by guest root ({nden} refused, {nall} obtained)")
        if what in ("prog", "link"):
            need(nden == attached,
                 f"{what} handles: the refused {what}s are exactly the sensor's {attached} attached programs ({nden})")
        need(d == nden and len(evs) == nden + nall,
             f"{what} handles: one event per call, {nden} denied ({d} denied of {len(evs)} events)")
    elif l[0] == "CALL":
        _, pid, op, want, ret, *what = l
        pid, r, what = int(pid), int(ret), " ".join(what)
        label = f"{op} {what}".strip()
        if want == "denied":
            d = denied(pid, op)
            others = [e for e in tam.get((pid, op), []) if e.get("denied") is not True]
            need(r == EPERM, f"{label}: refused with EPERM (result {r})")
            need(len(d) == 1 and not others, f"{label}: one proc.tamper denied:true ({len(d)} denied, {len(others)} other)")
        elif want == "ok" and op == "bpf":
            evs = tam.get((pid, op), [])
            need(r >= 0, f"{label} still loads (result {r})")
            need(len(evs) == 1 and evs[0].get("denied") is False and evs[0].get("success") is True,
                 f"{label}: recorded, not denied ({[(e.get('success'), e.get('denied')) for e in evs]})")
        elif want == "setup":
            need(r >= 0, f"setup: a bpffs instance mounts outside /sys/fs/bpf ({what}, result {r})")
        elif want == "sigio":
            need(len(denied(pid, "fcntl")) >= 1, f"SIGKILL to the relay as an I/O signal refused and recorded "
                 f"({len(denied(pid, 'fcntl'))} denied)")
        elif want == "ok" and op == "openat":
            last_tamper = max((e["seq"] for e in ev if e["kind"] == "proc.tamper" and e.get("denied")), default=0)
            w = [e for e in ev if e["kind"] == "fs.local.write" and e.get("pid") == pid and what in e.get("paths", [])]
            need(r >= 0 and bool(w) and w[0]["seq"] > last_tamper,
                 f"sensor still reports after the attempts (write {what}: {len(w)} events)")
alive = [l for l in lines if l[0] == "ALIVE"]
need(alive == [["ALIVE", "yes"]], f"relay alive after every attempt ({alive})")
bad = [e for e in ev if e["kind"] in ("sensor.dead", "sensor.gap", "sensor.spoof", "coverage.missing")
       and e.get("source") in ("proc", None)]
need(not bad, f"no sensor failure recorded ({[(e['kind'], e.get('reason')) for e in bad]})")
need(int(running) >= 1, "sandbox still running after the attempts")
need("docker-ok" in open(docker).read(), "Docker still runs a container (runc's cgroup-device programs load)")
print(f"mode: {mode}")
if fail:
    print(f"{len(fail)} FAILED:"); [print("  " + f) for f in fail]
sys.exit(1 if fail else 0)
PY
echo "PASS: eBPF sensor tamper protection ($(ks_mode) mode)"
