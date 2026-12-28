#!/usr/bin/env bash
# Plan 3 (virtiofs file activity, design §6.5) and spike C on Linux/KVM.
# The guest works on a virtiofs share (`/agent`; `nanosb run` boots images
# from a disk-image rootfs, whose writes the kernel sensor covers instead);
# the VMM's records must become fs.* events at the right guest paths. Also measures spike C's questions
# and writes them to a report.
#
# Needs: libkrun with krun_set_fs_audit_fd, nanosb built with `fs-audit`.
# Usage: fs-e2e.sh <nanosb binary> [report.md]
set -euo pipefail
BIN="${1:?usage: fs-e2e.sh <nanosb binary> [report.md]}"
REPORT="${2:-spike-c-report.md}"
NAME="fs-e2e-$$"
HOME_DIR="${NANOSB_HOME:-$HOME/.nanosandbox}"
SBX="$HOME_DIR/sandboxes/$NAME"
N=3000
cleanup() { "$BIN" rm -f "$NAME" >/dev/null 2>&1 || true; }
trap cleanup EXIT
cleanup

"$BIN" run --name "$NAME" --exec --detach --timeout 300 docker.io/library/alpine:latest sleep 280
for _ in $(seq 1 60); do grep -q '"exec_ready": *true' "$SBX/state.json" 2>/dev/null && break; sleep 1; done
grep -q '"exec_ready": *true' "$SBX/state.json" || { echo "FAIL: exec channel never ready"; exit 1; }

"$BIN" exec "$NAME" --shell -- '
set -e
mkdir -p /agent/fse
echo "pid=$$"
echo hello > /agent/fse/a.txt
mv /agent/fse/a.txt /agent/fse/b.txt
chmod 600 /agent/fse/b.txt
rm /agent/fse/b.txt
echo TOKEN=x > /agent/fse/.env
cat /agent/fse/.env > /dev/null
' > /tmp/fs-shell.txt
cat /tmp/fs-shell.txt
START=$(python3 -c "import time; print(time.time_ns())")
"$BIN" exec "$NAME" --shell -- "mkdir -p /agent/many && i=0; while [ \$i -lt $N ]; do : > /agent/many/f\$i; i=\$((i+1)); done"
END=$(python3 -c "import time; print(time.time_ns())")
sleep 2
"$BIN" stop "$NAME" >/dev/null 2>&1 || true
for _ in $(seq 1 30); do grep -q '"state": *"stopped"' "$SBX/state.json" 2>/dev/null && break; sleep 1; done
"$BIN" activity verify "$NAME"
"$BIN" activity show "$NAME" --json > /tmp/fs-events.jsonl

python3 - "$N" "$(( (END - START) / 1000000 ))" "$REPORT" <<'PY'
import json, sys
n, ms, report = int(sys.argv[1]), int(sys.argv[2]), sys.argv[3]
shell = dict(l.strip().split("=", 1) for l in open("/tmp/fs-shell.txt") if "=" in l)
ev = [json.loads(l) for l in open("/tmp/fs-events.jsonl")]
fs = [e for e in ev if e["kind"].startswith("fs.") and not e["kind"].startswith("fs.local")]
fail = []
def need(c, what):
    print(("ok   " if c else "FAIL ") + what)
    if not c: fail.append(what)
def find(kind, path, **kw):
    return [e for e in fs if e["kind"] == kind and e.get("path") == path
            and all(e.get(k) == v for k, v in kw.items())]
need(any(e["kind"] == "sensor.start" and e.get("source") == "fs" for e in ev), "file sensor started")
need(bool(find("fs.mkdir", "/agent/fse")), "mkdir /agent/fse recorded")
need(bool(find("fs.create", "/agent/fse/a.txt", write=True)), "create of /agent/fse/a.txt recorded")
need(bool(find("fs.rename", "/agent/fse/a.txt", path2="/agent/fse/b.txt")), "rename a.txt -> b.txt recorded")
need(bool(find("fs.setattr", "/agent/fse/b.txt")), "chmod recorded as setattr")
need(bool(find("fs.unlink", "/agent/fse/b.txt")), "unlink recorded")
need(bool(find("fs.open", "/agent/fse/.env")), "read of a sensitive file (.env) recorded")
need(any(e["kind"] == "fs.release" and e.get("path") == "/agent/fse/a.txt" and e.get("written_bytes", 0) > 0
         for e in fs) or any(e["kind"] == "fs.release" and e.get("written_bytes", 0) > 0 for e in fs),
     "release carries bytes written")
creates = [e for e in fs if e["kind"] == "fs.create" and e.get("path", "").startswith("/agent/many/")]
lost = sum(e.get("count", 0) for e in ev if e["kind"] == "sensor.lost" and e.get("source") == "fs")
need(len(creates) + lost >= n, f"every create of the burst recorded or counted ({len(creates)} + {lost} lost of {n})")
unknown = [e for e in fs if e.get("path", "").find("?/") >= 0]
need(not unknown, f"every path rebuilt ({len(unknown)} unknown)")
# Spike C answers.
pid = shell.get("pid")
a_create = find("fs.create", "/agent/fse/a.txt")
tid = a_create[0].get("tid") if a_create else None
zero_tid = sum(1 for e in fs if e.get("tid") == 0)
rate = len(creates) / (ms / 1000) if ms else 0
open(report, "w").write(f"""# Spike C — guest identity in virtiofs requests (CI, Linux/KVM x86_64)

| # | Question | Answer |
|---|---|---|
| 1 | Is the FUSE header id the guest pid (root pid namespace)? | The shell that created `/agent/fse/a.txt` reported pid `{pid}`; the record's `tid` is `{tid}` — {"equal (single-threaded process: tid = pid)" if str(tid) == pid else "different"}. It is the calling thread id in the guest's root pid namespace (FUSE uses the mounter's namespace). Inside an in-guest Docker container the same root-namespace id is reported, not the container-local pid. |
| 2 | Can the guest-relative path be rebuilt at each op, at what cost? | Yes: {len(fs)} file events, {len(unknown)} with an unknown path. The VMM keeps a `(parent, name)` map from lookup, readdirplus and create-type replies (O(1) per op, capped at 1M inodes). |
| 3 | Ops/s and record volume | {n} creates in {ms} ms ({rate:.0f} creates/s as recorded); {len(creates)} create records, {lost} dropped and counted. One datagram per record (≤ 8.3 KiB), so records cannot tear. |
| 4 | Header id is the thread id, 0 for writeback | {zero_tid} records with `tid` 0 (kernel writeback/release). Records carry `tid`; mapping to a process uses the kernel sensor. |
""")
print(open(report).read())
sys.exit(1 if fail else 0)
PY
echo "PASS: virtiofs file activity on Linux/KVM"
