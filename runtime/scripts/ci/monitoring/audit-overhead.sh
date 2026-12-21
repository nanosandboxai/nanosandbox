#!/usr/bin/env bash
# Overhead of the guest kernel sensor (design §6.7, plan 5; spike B
# question 2 with the real relay and rule set v1) on Linux/KVM: the same
# workloads in a monitored sandbox (audit relay on) and a `--no-monitor` one
# (no relay, audit off), interleaved, medians compared.
#   - exec storm (worst case, reported): 2000 x /bin/true
#   - realistic agent workload (gated at the design's 5 % budget): Python
#     byte-compiling its standard library plus 300 subprocesses (several
#     seconds, process + file heavy)
#
# Usage: audit-overhead.sh <nanosb binary> [runs]
set -euo pipefail
BIN="${1:?usage: audit-overhead.sh <nanosb binary> [runs]}"
RUNS="${2:-5}"
HOME_DIR="${NANOSB_HOME:-$HOME/.nanosandbox}"
MON="ovh-mon-$$"; RAW="ovh-raw-$$"
cleanup() { for n in "$MON" "$RAW"; do "$BIN" rm -f "$n" >/dev/null 2>&1 || true; done; }
trap cleanup EXIT
cleanup

"$BIN" run --name "$MON" --exec --detach --timeout 900 docker.io/library/python:3.12-alpine sleep 880
"$BIN" run --name "$RAW" --exec --detach --no-monitor --timeout 900 docker.io/library/python:3.12-alpine sleep 880
for n in "$MON" "$RAW"; do
  for _ in $(seq 1 60); do grep -q '"exec_ready": *true' "$HOME_DIR/sandboxes/$n/state.json" 2>/dev/null && break; sleep 1; done
done

# One timed run (ms, host clock; the guest's busybox `date` has no %N).
timed() {  # name script
  local s e
  s=$(python3 -c "import time; print(time.time_ns())")
  "$BIN" exec "$1" --shell -- "$2" >/dev/null 2>&1 || true
  e=$(python3 -c "import time; print(time.time_ns())")
  echo $(( (e - s) / 1000000 ))
}
STORM='i=0; while [ $i -lt 2000 ]; do /bin/true; i=$((i+1)); done'
REAL='rm -rf /tmp/pyc && python3 -m compileall -q -j 1 -o 0 -d /tmp/pyc /usr/local/lib/python3.12 -f -x "test|idlelib|tkinter|lib2to3" && python3 -c "import subprocess; [subprocess.run([\"true\"]) for _ in range(300)]"'

: > /tmp/ovh.txt
for i in $(seq 1 "$RUNS"); do
  for w in storm real; do
    script=$([ "$w" = storm ] && echo "$STORM" || echo "$REAL")
    if [ $((i % 2)) -eq 1 ]; then a="$MON"; b="$RAW"; else a="$RAW"; b="$MON"; fi
    echo "$w $a $(timed "$a" "$script")" >> /tmp/ovh.txt
    echo "$w $b $(timed "$b" "$script")" >> /tmp/ovh.txt
  done
done
cat /tmp/ovh.txt

python3 - "$MON" "$RAW" <<'PY'
import statistics, sys
mon, raw = sys.argv[1], sys.argv[2]
rows = [l.split() for l in open("/tmp/ovh.txt") if len(l.split()) == 3]
def med(w, n):
    return statistics.median(int(r[2]) for r in rows if r[0] == w and r[1] == n)
fail = []
def need(c, what):
    print(("ok   " if c else "FAIL ") + what)
    if not c: fail.append(what)
out = []
for w, label in [("storm", "exec storm (2000 x /bin/true, worst case)"), ("real", "Python compileall of the stdlib + 300 subprocesses")]:
    m, r = med(w, mon), med(w, raw)
    pct = (m / r - 1) * 100 if r else 0
    out.append(f"| {label} | {r} ms | {m} ms | {pct:+.1f} % |")
    if w == "real":
        need(pct <= 5.0, f"realistic workload overhead {pct:+.1f} % within the 5 % budget")
    else:
        print(f"info exec storm overhead {pct:+.1f} % (worst case, not gated)")
open("spike-b-overhead.md", "w").write(
    "| Workload | Unmonitored | Kernel sensor on | Overhead |\n|---|---|---|---|\n" + "\n".join(out) + "\n")
print(open("spike-b-overhead.md").read())
sys.exit(1 if fail else 0)
PY
echo "PASS: kernel sensor overhead on Linux/KVM"
