#!/usr/bin/env bash
# Live check of the eBPF kernel sensor (design 2026-12-21 §7 item 1): init
# starts the relay before the workload, the host accepts its one stream,
# and guest activity becomes proc.* / fs.local.* events. Also the kernel-
# sensor cases of the evasion suite (activity-monitoring design §9.5):
# user namespaces, io_uring, guest root trying to kill the relay, and a
# guest process impersonating the relay.
#
#   - the workload's very first action (a write to /tmp, before any exec)
#     is recorded: in disk mode the sensor is ready in the new root before
#     the workload starts (Review Focus 3);
#   - exec argv, connect, unshare -U, io_uring_setup, redaction of a planted
#     secret (exec argv, console, log);
#   - `kill -9` of the relay by guest root is refused and recorded
#     (proc.tamper denied:true), the relay keeps running;
#   - a second connection to the relay port from the guest (the relay
#     binary run by guest root) is a sensor.spoof: the sandbox is stopped
#     (fail closed).
# Runs in the rootfs mode of NANOSB_OCI_ROOTFS (unset: disk, dir: directory).
#
# Usage: proc-e2e.sh <nanosb binary>
set -euo pipefail
BIN="${1:?usage: proc-e2e.sh <nanosb binary>}"
HERE="$(cd "$(dirname "$0")" && pwd)"
. "$HERE/lib-ksensor.sh"
NAME="proc-e2e-$$"
HOME_DIR="${NANOSB_HOME:-$HOME/.nanosandbox}"
SBX="$HOME_DIR/sandboxes/$NAME"
SECRET="PLANTEDproc0123456789"
WORK="$(mktemp -d)"
cleanup() { "$BIN" rm -f "$NAME" >/dev/null 2>&1 || true; rm -rf "$WORK"; }
trap cleanup EXIT

"$BIN" run --name "$NAME" --exec --detach --run-as-root --timeout 300 -e "API_TOKEN=$SECRET" \
  docker.io/library/python:3.12-alpine /bin/sh -c 'echo first > /tmp/proc-first; echo console-line; sleep 280' >/dev/null
ks_wait_exec "$BIN" "$NAME"

"$BIN" exec "$NAME" -- /bin/ls -la /etc >/dev/null
# The secret is in the sandbox env (so the redactor knows it) and literally
# in this argv: exec.request and the kernel's proc.exec must both redact it.
"$BIN" exec "$NAME" -- /bin/echo "token=$SECRET" >/dev/null
"$BIN" exec "$NAME" -- wget -q -T 3 -O /dev/null http://1.1.1.1/ || true
"$BIN" exec "$NAME" -- unshare -U /bin/true || true
"$BIN" exec "$NAME" -- python3 -c 'import ctypes; print(ctypes.CDLL(None).syscall(425, 1, 0))' || true
# Guest root tries to kill the relay: refused, and it keeps running.
RELAY=$("$BIN" exec "$NAME" --shell -- 'for p in /proc/[0-9]*; do case "$(tr "\0" " " < $p/cmdline 2>/dev/null)" in *exec-agent\ monitor*) echo ${p#/proc/};; esac; done' 2>/dev/null | head -1)
"$BIN" exec "$NAME" --shell -- "kill -9 $RELAY 2>&1; echo kill-rc=\$?" > "$WORK/kill.txt" 2>&1 || true
sleep 2
"$BIN" exec "$NAME" --shell -- "[ -d /proc/$RELAY ] && echo relay-alive" > "$WORK/alive.txt" 2>&1 || true
"$BIN" exec "$NAME" -- /bin/echo "after=$SECRET" >/dev/null || true
sleep 2
# A guest process dials the relay port as a second relay: fail closed.
"$BIN" exec "$NAME" -- /.nanosb-bin/exec-agent monitor 1025 > "$WORK/dialler.txt" 2>&1 || true
STATE=""
for _ in $(seq 1 30); do
  STATE=$(python3 -c "import json,sys; print(json.load(open(sys.argv[1]))['state'])" "$SBX/state.json" 2>/dev/null || true)
  case "$STATE" in error | stopped) break ;; esac
  sleep 1
done
ks_stop "$BIN" "$NAME"

"$BIN" activity verify "$NAME"
"$BIN" activity show "$NAME" --json > "$WORK/events.jsonl"
"$BIN" activity detect "$NAME" --json > "$WORK/findings.json"

python3 - "$SECRET" "$SBX" "$WORK" "$RELAY" "$STATE" "$(ks_mode)" <<'PY'
import json, os, sys
secret, sbx, work, relay, state, mode = sys.argv[1:7]
ev = [json.loads(l) for l in open(os.path.join(work, "events.jsonl"))]
rules = {f["rule"] for f in json.load(open(os.path.join(work, "findings.json")))}
fail = []
def need(c, what):
    print(("PASS " if c else "FAIL ") + what)
    if not c: fail.append(what)
of = lambda k: [e for e in ev if e["kind"] == k]
need(any(e.get("source") == "proc" for e in of("sensor.start")), "kernel sensor started (relay accepted)")
need(not any(e.get("source") == "proc" for e in of("coverage.missing")),
     f"no coverage.missing for proc {[e.get('reason') for e in of('coverage.missing') if e.get('source')=='proc']}")
first = [e for e in of("fs.local.write") if "/tmp/proc-first" in e.get("paths", [])]
need(bool(first) and first[0].get("success") is True,
     f"the workload's first action (write /tmp/proc-first) is recorded ({mode} mode)")
execs = of("proc.exec")
ls_execs = [e for e in execs if "-la" in e.get("argv", []) and "/etc" in e.get("argv", [])]
need(bool(ls_execs) and str(ls_execs[0]["argv"][0]).endswith("ls"),
     f"exec of ls recorded with argv ({len(execs)} proc.exec; ls: {[e.get('argv') for e in ls_execs][:2]})")
need(all(e.get("origin") == "guest" for e in ev if e["kind"].startswith(("proc.", "fs.local."))),
     "proc.* and fs.local.* events are guest-asserted")
need(any(e.get("dst_ip") == "1.1.1.1" and e.get("dst_port") == 80 for e in of("proc.connect")), "connect to 1.1.1.1:80 recorded")
need(any(e.get("op") == "unshare" for e in of("proc.priv")), "user namespace (unshare) recorded")
need(any(e.get("op") == "io_uring_setup" for e in of("proc.tamper")), "io_uring_setup attempt recorded")
kill_out = open(os.path.join(work, "kill.txt")).read()
need(bool(relay) and "kill-rc=0" not in kill_out, f"kill -9 of the relay ({relay}) refused: {kill_out.strip()!r}")
kills = [e for e in of("proc.tamper") if e.get("op") == "kill" and e.get("denied") is True
         and str(e.get("target_pid")) == relay]
need(len(kills) == 1, f"the refused kill is recorded as proc.tamper denied:true ({len(kills)})")
need("relay-alive" in open(os.path.join(work, "alive.txt")).read(), "the relay still runs after the attempt")
spoof = [e for e in of("sensor.spoof") if "another connection" in str(e.get("reason", ""))]
dead_before = [e for e in of("sensor.dead") if e.get("source") == "proc" and (not spoof or e["seq"] < spoof[0]["seq"])]
need(not dead_before, f"no sensor.dead before the impersonation ({len(dead_before)})")
need(bool(spoof), "a second relay connection from the guest is a sensor.spoof")
need(state == "error", f"the sandbox was stopped for it (state {state!r})")
for r in ["proc.tamper", "proc.privilege", "sensor.spoof"]:
    need(r in rules, f"detection: {r}")
console = os.path.join(sbx, "logs", "console.log")
data = open(console, "rb").read() if os.path.exists(console) else b""
need(b"console-line" in data and secret.encode() not in data, "console log written and the planted secret absent from it")
act = os.path.join(sbx, "activity")
leaked = [f for f in os.listdir(act) if secret.encode() in open(os.path.join(act, f), "rb").read()]
need(not leaked, f"exec env secret absent from proc.exec argv and the log {leaked}")
print(f"mode: {mode}")
if fail:
    from collections import Counter
    print("event kinds:", dict(Counter(e["kind"] for e in ev)))
    for e in ev:
        if e["kind"].startswith(("sensor.", "coverage.")):
            print("  ", {k: e[k] for k in ("seq", "kind", "source", "reason", "count") if k in e})
    print(f"{len(fail)} FAILED:"); [print("  " + f) for f in fail]
sys.exit(1 if fail else 0)
PY
echo "PASS: eBPF kernel sensor ($(ks_mode) mode)"
