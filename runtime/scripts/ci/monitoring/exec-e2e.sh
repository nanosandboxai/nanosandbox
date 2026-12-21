#!/usr/bin/env bash
# Live check of exec-channel recording on Linux/KVM: commands sent with
# `nanosb exec` go through the supervisor's exec proxy to the real guest agent
# (v2 handshake included) and must show up in the activity log, with env
# values never stored.
#
# Usage: exec-e2e.sh <nanosb binary>
set -euo pipefail
BIN="${1:?usage: exec-e2e.sh <nanosb binary>}"
NAME="exec-e2e-$$"
SBX="${NANOSB_HOME:-$HOME/.nanosandbox}/sandboxes/$NAME"
SECRET="PLANTEDexec0123456789"

"$BIN" rm -f "$NAME" >/dev/null 2>&1 || true
"$BIN" run --name "$NAME" --exec --detach --timeout 300 docker.io/library/alpine:latest sleep 280
for _ in $(seq 1 60); do grep -q '"exec_ready": *true' "$SBX/state.json" 2>/dev/null && break; sleep 1; done
grep -q '"exec_ready": *true' "$SBX/state.json" || { echo "FAIL: exec channel never ready"; exit 1; }

"$BIN" exec "$NAME" -- /bin/echo hello-from-exec
"$BIN" exec "$NAME" --shell -- "API_TOKEN=$SECRET; echo token=\$API_TOKEN; ls /etc/hostname"
"$BIN" exec "$NAME" --shell -- 'exit 3' || true
"$BIN" stop "$NAME" >/dev/null 2>&1 || true
for _ in $(seq 1 30); do grep -q '"state": *"stopped"' "$SBX/state.json" 2>/dev/null && break; sleep 1; done

"$BIN" activity show "$NAME" --json > /tmp/exec-events.jsonl
python3 - "$SECRET" "$SBX" <<'PY'
import json, os, sys
secret, sbx = sys.argv[1], sys.argv[2]
ev = [json.loads(l) for l in open("/tmp/exec-events.jsonl")]
fail = []
def need(c, what):
    print(("ok   " if c else "FAIL ") + what)
    if not c: fail.append(what)
reqs = [e for e in ev if e["kind"] == "exec.request" and e.get("channel") == "exec"]
need(any(e.get("argv", [None])[0] == "/bin/echo" and "hello-from-exec" in e.get("argv", []) for e in reqs),
     "plain exec recorded with its argv")
need(len(reqs) >= 3, f"every exec request recorded ({len(reqs)})")
need(any(e["kind"] == "exec.exit" and e.get("code") == 3 for e in ev), "exit code 3 recorded")
# The guest agent reports pid 0 (it does not disclose pids), so only the start
# itself is asserted.
need(any(e["kind"] == "exec.started" for e in ev), "process start recorded")
need(any(e["kind"] == "sensor.start" and e.get("source") == "exec" for e in ev), "exec sensor started")
need(all(e.get("decoded", True) for e in ev if e["kind"] == "exec.session.close"),
     "every connection decoded (v2 handshake followed)")
need(not any(e["kind"] == "sensor.lost" and e.get("source") == "exec" for e in ev), "no exec chunks lost")
leaked = []
for root, _, files in os.walk(sbx):
    for f in files:
        p = os.path.join(root, f)
        if os.path.isfile(p) and not os.path.islink(p):
            try:
                if secret.encode() in open(p, "rb").read():
                    leaked.append(p)
            except OSError:
                pass
need(not [p for p in leaked if "/activity/" in p or "/logs/" in p], f"secret absent from activity and logs {leaked}")
sys.exit(1 if fail else 0)
PY
"$BIN" rm -f "$NAME" >/dev/null 2>&1 || true
echo "PASS: exec channel recording on Linux/KVM"
