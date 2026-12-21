#!/usr/bin/env bash
# Live check of the guest kernel sensor (activity-monitoring design §6.7,
# plan 5) on Linux/KVM: init starts the audit relay (KRUN_MONITOR) before the
# workload, the host accepts its one stream, and guest activity becomes
# proc.* events. Also the kernel-sensor cases of the evasion suite (§9.5):
# user namespaces, io_uring, and guest root killing the relay.
#
# Needs: firmware with the audit overlay and its marker, a libkrun with the
# KRUN_MONITOR init hook, an exec agent with the `monitor` subcommand.
#
# Usage: proc-e2e.sh <nanosb binary>
set -euo pipefail
BIN="${1:?usage: proc-e2e.sh <nanosb binary>}"
NAME="proc-e2e-$$"
HOME_DIR="${NANOSB_HOME:-$HOME/.nanosandbox}"
SBX="$HOME_DIR/sandboxes/$NAME"
SECRET="PLANTEDproc0123456789"
cleanup() { "$BIN" rm -f "$NAME" >/dev/null 2>&1 || true; }
trap cleanup EXIT
cleanup

"$BIN" run --name "$NAME" --exec --detach --timeout 300 -e "API_TOKEN=$SECRET" docker.io/library/python:3.12-alpine sleep 280
for _ in $(seq 1 60); do grep -q '"exec_ready": *true' "$SBX/state.json" 2>/dev/null && break; sleep 1; done
grep -q '"exec_ready": *true' "$SBX/state.json" || { echo "FAIL: exec channel never ready"; exit 1; }

"$BIN" exec "$NAME" -- /bin/ls -la /etc >/dev/null
# The secret is in the sandbox env (so the redactor knows it) and literally
# in this argv: exec.request and the kernel's proc.exec must both redact it.
"$BIN" exec "$NAME" -- /bin/echo "token=$SECRET" >/dev/null
"$BIN" exec "$NAME" -- wget -q -T 3 -O /dev/null http://1.1.1.1/ || true
"$BIN" exec "$NAME" -- unshare -U /bin/true || true
"$BIN" exec "$NAME" -- python3 -c 'import ctypes; print(ctypes.CDLL(None).syscall(425, 1, 0))' || true
sleep 3
# Guest root kills the relay: the host must report the sensor dead.
"$BIN" exec "$NAME" --shell -- 'kill -9 $(pgrep -f "exec-agent monitor") 2>/dev/null; echo killed' || true
sleep 12
# Spike B question 11: with no audit daemon the kernel prints records itself.
# Does that path reach the console log, and is it redacted there?
"$BIN" exec "$NAME" -- /bin/echo "after=$SECRET" >/dev/null || true
sleep 2
"$BIN" stop "$NAME" >/dev/null 2>&1 || true
for _ in $(seq 1 30); do grep -q '"state": *"stopped"' "$SBX/state.json" 2>/dev/null && break; sleep 1; done

"$BIN" activity verify "$NAME"
"$BIN" activity show "$NAME" --json > /tmp/proc-events.jsonl
"$BIN" activity detect "$NAME" --json > /tmp/proc-findings.json

python3 - "$SECRET" "$SBX" <<'PY'
import json, os, sys
secret, sbx = sys.argv[1], sys.argv[2]
ev = [json.loads(l) for l in open("/tmp/proc-events.jsonl")]
rules = {f["rule"] for f in json.load(open("/tmp/proc-findings.json"))}
fail = []
def need(c, what):
    print(("ok   " if c else "FAIL ") + what)
    if not c: fail.append(what)
of = lambda k: [e for e in ev if e["kind"] == k]
need(any(e.get("source") == "proc" for e in of("sensor.start")), "kernel sensor started (relay accepted)")
need(not any(e.get("source") == "proc" for e in of("coverage.missing")),
     f"no coverage.missing for proc {[e.get('reason') for e in of('coverage.missing') if e.get('source')=='proc']}")
execs = of("proc.exec")
ls_execs = [e for e in execs if "-la" in e.get("argv", []) and "/etc" in e.get("argv", [])]
need(bool(ls_execs) and str(ls_execs[0]["argv"][0]).endswith("ls"),
     f"exec of ls recorded with argv ({len(execs)} proc.exec; ls: {[e.get('argv') for e in ls_execs][:2]}; "
     f"samples: {[(e.get('exe'), e.get('argv')) for e in execs[:4]]})")
need(all(e.get("origin") == "guest" for e in execs), "proc.* events are guest-asserted")
need(any(e.get("dst_ip") == "1.1.1.1" and e.get("dst_port") == 80 for e in of("proc.connect")), "connect to 1.1.1.1:80 recorded")
need(any(e.get("op") == "unshare" for e in of("proc.priv")), "user namespace (unshare) recorded")
need(any(e.get("op") == "io_uring_setup" for e in of("proc.tamper")), "io_uring_setup attempt recorded")
need(any(e.get("source") == "proc" for e in of("sensor.dead")), "relay killed by guest root -> sensor.dead")
for r in ["proc.tamper", "proc.privilege", "sensor.dead"]:
    need(r in rules, f"detection: {r}")
console = open(os.path.join(sbx, "logs", "console.log"), "rb").read() if os.path.exists(os.path.join(sbx, "logs", "console.log")) else b""
audit_lines = [l for l in console.split(b"\n") if b"audit" in l and (b"type=13" in l or b"syscall=" in l)]
print(f"spike B Q11: {len(audit_lines)} kernel audit lines on the console after the relay died")
need(secret.encode() not in console, "kernel audit lines on the console are redacted (secret absent from console.log)")
with open("spike-b-q11.md", "w") as f:
    f.write(f"| 11 | Kernel->console audit path as a cross-check | After the relay was killed, {len(audit_lines)} kernel audit records "
            f"reached the console log ({'usable as a cross-check: they arrive without guest userspace' if audit_lines else 'none: the kernel console log level keeps them off the console'}); "
            f"the console log is redacted (planted secret absent). |\n")
act = os.path.join(sbx, "activity")
leaked = [f for f in os.listdir(act) if secret.encode() in open(os.path.join(act, f), "rb").read()]
need(not leaked, f"exec env secret absent from proc.exec argv and the log {leaked}")
if fail:
    from collections import Counter
    print("event kinds:", dict(Counter(e["kind"] for e in ev)))
    for e in ev:
        if e["kind"].startswith(("sensor.", "coverage.")):
            print("  ", {k: e[k] for k in ("seq", "kind", "source", "reason", "count") if k in e})
sys.exit(1 if fail else 0)
PY
echo "PASS: guest kernel sensor on Linux/KVM"
