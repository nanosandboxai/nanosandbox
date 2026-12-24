#!/usr/bin/env bash
# Agent toolchains with the guest hardening (kernel.io_uring_disabled=2 and
# the other boot sysctls, design §6.6.6), the firmware trims (no /dev/mem,
# /proc/kcore, debugfs, SysRq, modules) and the eBPF kernel sensor on
# (design 2026-12-21 §7 item 3; Review Focus 1: runc's cgroup-device BPF
# programs must still load):
#   Python (asyncio, subprocess, file I/O), Rust (cargo build), Docker
#   (dockerd in Docker mode runs a container and builds an image).
# Node.js is covered by hardening-e2e.sh.
#
# Usage: toolchains-e2e.sh <nanosb binary>
set -euo pipefail
BIN="${1:?usage: toolchains-e2e.sh <nanosb binary>}"
HOME_DIR="${NANOSB_HOME:-$HOME/.nanosandbox}"
PY="tc-py-$$"; RS="tc-rs-$$"; DK="tc-dk-$$"
cleanup() { for n in "$PY" "$RS" "$DK"; do "$BIN" stop "$n" >/dev/null 2>&1 || true; "$BIN" rm -f "$n" >/dev/null 2>&1 || true; done; }
trap cleanup EXIT
cleanup

# Quotes do not survive the VM boot command line, so scripts travel base64.
run_b64() {  # name image script
  local b64; b64=$(printf '%s' "$3" | base64 | tr -d '\n')
  "$BIN" run --name "$1" --timeout 600 -e "S=$b64" -f "$2" /bin/sh -c 'echo $S|base64 -d|sh' 2>&1 || true
}

PY_SCRIPT=$(cat <<'SH'
python3 - <<'PYEOF'
import asyncio, subprocess, pathlib
async def main():
    p = await asyncio.create_subprocess_exec("echo", "hi", stdout=asyncio.subprocess.PIPE)
    out, _ = await p.communicate()
    return out.decode().strip()
f = pathlib.Path("/tmp/x"); f.write_bytes(b"y" * (1 << 20))
ok = asyncio.run(main()) == "hi" and len(f.read_bytes()) == 1 << 20 \
     and subprocess.run(["true"]).returncode == 0
print("python-ok" if ok else "python-bad")
PYEOF
SH
)
run_b64 "$PY" docker.io/library/python:3.12-alpine "$PY_SCRIPT" > /tmp/tc-py.txt

RS_SCRIPT=$(cat <<'SH'
cd /tmp && cargo new --vcs none hello >/dev/null 2>&1 && cd hello && cargo build -q 2>&1 && ./target/debug/hello && echo rust-ok
SH
)
run_b64 "$RS" docker.io/library/rust:1-alpine "$RS_SCRIPT" > /tmp/tc-rs.txt

# Docker mode: dockerd supervised by the exec agent, host networking.
MANIFEST=$(mktemp -d)/sandbox.yml
cat > "$MANIFEST" <<EOF
sandboxes:
  $DK:
    image: docker.io/library/docker:27-dind
    cpus: 2
    memory: 3072
    docker:
      enabled: true
      data_size_bytes: 4294967296
EOF
"$BIN" apply -f "$MANIFEST" > /tmp/tc-dk-apply.txt 2>&1 || true
ready=0
for _ in $(seq 1 300); do
  if "$BIN" describe "$DK" 2>/dev/null | grep -F "docker: ready" >/dev/null; then ready=1; break; fi
  sleep 1
done
if [ "$ready" = 1 ]; then
  "$BIN" exec "$DK" -- docker run --rm docker.io/library/alpine:latest echo docker-ok > /tmp/tc-dk.txt 2>&1 || true
  # Container limits: Docker mode keeps every cgroup controller on for the
  # workload's cgroups (the guest init enables memory and io only for it).
  "$BIN" exec "$DK" --shell -- 'docker run --rm --memory 64m --cpus 0.5 docker.io/library/alpine:latest sh -c "echo limits mem=\$(cat /sys/fs/cgroup/memory.max) cpu=\$(cat /sys/fs/cgroup/cpu.max)"; echo controllers=$(cat /sys/fs/cgroup/cgroup.controllers)' >> /tmp/tc-dk.txt 2>&1 || true
  # Guest-local file records the sensor makes during a Docker build.
  B_START=$(python3 -c "import time; print(time.time_ns())")
  "$BIN" exec "$DK" --shell -- 'mkdir -p /tmp/b && cd /tmp/b && printf "FROM docker.io/library/alpine:latest\nRUN apk add --no-cache curl && for i in \$(seq 1 200); do echo \$i > /tmp/f\$i; done\n" > Dockerfile && docker build --network host -q -t tc-build . && echo build-ok' >> /tmp/tc-dk.txt 2>&1 || true
  B_MS=$(( ($(python3 -c "import time; print(time.time_ns())") - B_START) / 1000000 ))
  "$BIN" activity show "$DK" --json > /tmp/tc-dk-events.jsonl 2>/dev/null || true
  python3 - "$B_MS" <<'Q6'
import json, sys
ms = int(sys.argv[1])
ev = [json.loads(l) for l in open("/tmp/tc-dk-events.jsonl")]
local = [e for e in ev if e["kind"].startswith("fs.local.")]
proc = [e for e in ev if e["kind"].startswith("proc.")]
lost = sum(1 for e in ev if e["kind"] == "sensor.lost")
print(f"info docker build (apk add + 200 file writes) {ms} ms with the kernel sensor on: "
      f"{len(local)} fs.local.* and {len(proc)} proc.* events in the log, {lost} loss reports")
Q6
else
  { echo "docker never ready"; tail -20 /tmp/tc-dk-apply.txt; "$BIN" describe "$DK" 2>&1 | tail -20; } > /tmp/tc-dk.txt
fi

for f in py rs dk; do echo "--- $f"; tail -5 "/tmp/tc-$f.txt"; done
python3 - <<'PYCHK'
fail = []
def need(c, what):
    print(("ok   " if c else "FAIL ") + what)
    if not c: fail.append(what)
need("python-ok" in open("/tmp/tc-py.txt").read(), "Python: asyncio, subprocess and file I/O work")
need("rust-ok" in open("/tmp/tc-rs.txt").read(), "Rust: cargo build of a new crate works")
need("docker-ok" in open("/tmp/tc-dk.txt").read(), "Docker mode: dockerd runs a container")
need("build-ok" in open("/tmp/tc-dk.txt").read(), "Docker mode: docker build works with the kernel sensor on")
dk = open("/tmp/tc-dk.txt").read()
need("limits mem=67108864 cpu=50000 100000" in dk,
     f"Docker mode: docker run --memory and --cpus take effect ({[l for l in dk.splitlines() if l.startswith('limits')]})")
ctrl = [l for l in dk.splitlines() if l.startswith("controllers=")]
need(bool(ctrl) and {"cpu", "memory", "io", "pids"} <= set(ctrl[0][len("controllers="):].split()),
     f"Docker mode: cpu, memory, io and pids are on for the workload's cgroups ({ctrl[:1]})")
raise SystemExit(1 if fail else 0)
PYCHK
echo "PASS: agent toolchains with guest hardening and the kernel sensor"
