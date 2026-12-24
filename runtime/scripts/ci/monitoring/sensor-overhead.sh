#!/usr/bin/env bash
# Overhead of the eBPF kernel sensor (design 2026-12-21 §2, §7 item 5): the
# same workloads in a sandbox with the proc layer off (baseline "A": no
# relay, no programs; every other layer on) and one with the shipped sensor
# ("B"), interleaved in rotating order, medians compared. Gate: <= 5 % on
# each realistic workload in every round; the per-round overheads, their
# mean and spread are reported.
#   - storm (worst case, reported only): 2000 execs of a tiny static binary
#            (busybox's /bin/true may run in the shell's process)
#   - real:  Python byte-compiling its standard library into /tmp plus 300
#            subprocesses (process and file heavy)
#   - build: a C project of 240 files built with make -j2 in /home/cb, a
#            project-like directory the sensor does not watch (gcc's own
#            temporary files still go to /tmp); build-base is installed
#            before timing
#   - build-tmp (reported only): the same build inside /tmp, where every
#            object write is a watched write (the worst case for builds)
# Times are taken inside the guest (monotonic clock around the workload).
#
# Between-sandbox noise: every variant gets fresh sandboxes in each of
# SENSOR_OVERHEAD_ROUNDS rounds (default 1; runs per round = [runs]), and a
# second baseline "A2" (proc off as A) measures how far two identical
# sandboxes differ; an overhead below that spread is not distinguishable.
#
# Extra variants (temporary sensor builds, e.g. to measure one hook) run
# alongside: SENSOR_OVERHEAD_VARIANTS="C=<guest-bin dir> D=<dir>", each dir
# holding an exec-agent (passed as NANOSB_GUEST_BIN_DIR). They are reported
# against A and not gated.
# Writes the table to sensor-overhead.md and the raw times to
# sensor-overhead.txt in the current directory.
#
# Usage: sensor-overhead.sh <nanosb binary> [runs per round]
set -euo pipefail
BIN="${1:?usage: sensor-overhead.sh <nanosb binary> [runs]}"
RUNS="${2:-9}"
HERE="$(cd "$(dirname "$0")" && pwd)"
. "$HERE/lib-ksensor.sh"
IMAGE=docker.io/library/python:3.12-alpine
WORK="$(mktemp -d)"
ROUNDS="${SENSOR_OVERHEAD_ROUNDS:-1}"
VARIANTS="A A2 B"
for kv in ${SENSOR_OVERHEAD_VARIANTS:-}; do VARIANTS="$VARIANTS ${kv%%=*}"; done
ROUND=1
name() { echo "ovh-$1-$ROUND-$$"; }
remove_all() { for v in $VARIANTS; do "$BIN" rm -f "$(name "$v")" >/dev/null 2>&1 || true; done; }
cleanup() { remove_all; rm -rf "$WORK"; }
trap cleanup EXIT

mkdir -p "$WORK/policy"; chmod 700 "$WORK/policy"
printf 'layers:\n  proc: false\n' > "$WORK/policy/proc-off.yml"; chmod 600 "$WORK/policy/proc-off.yml"
. "$HERE/overhead-workloads.sh"
# One timed run in the guest (ms).
timed() {  # sandbox script
  local b64; b64=$(printf '%s' "$2" | base64 | tr -d '\n')
  "$BIN" exec "$1" -- python3 -c '
import base64, subprocess, sys, time
s = base64.b64decode(sys.argv[1]).decode()
t = time.monotonic(); r = subprocess.run(["/bin/sh", "-c", s]); d = time.monotonic() - t
print(int(d * 1000) if r.returncode == 0 else -1)' "$b64"
}

OUT="sensor-overhead.txt"
: > "$OUT"
set -- $VARIANTS
NV=$#
for ROUND in $(seq 1 "$ROUNDS"); do
for v in $VARIANTS; do
  dir=""
  for kv in ${SENSOR_OVERHEAD_VARIANTS:-}; do [ "${kv%%=*}" = "$v" ] && dir="${kv#*=}"; done
  case "$v" in
    A | A2) NANOSB_MONITOR_POLICY="$WORK/policy/proc-off.yml" "$BIN" run --name "$(name "$v")" --exec --detach --run-as-root \
         --cpus 2 --memory 2048 --timeout 7200 "$IMAGE" sleep 7100 >/dev/null ;;
    B) "$BIN" run --name "$(name B)" --exec --detach --run-as-root --cpus 2 --memory 2048 --timeout 7200 "$IMAGE" sleep 7100 >/dev/null ;;
    *) NANOSB_GUEST_BIN_DIR="$dir" "$BIN" run --name "$(name "$v")" --exec --detach --run-as-root \
         --cpus 2 --memory 2048 --timeout 7200 "$IMAGE" sleep 7100 >/dev/null ;;
  esac
done
for v in $VARIANTS; do ks_wait_exec "$BIN" "$(name "$v")"; done

for v in $VARIANTS; do
  "$BIN" exec "$(name "$v")" --shell -- "$SETUP" | grep setup-ok >/dev/null || { echo "FAIL: setup in $v"; exit 1; }
done

for i in $(seq 1 "$RUNS"); do
  for w in storm real build build-tmp; do
    case "$w" in storm) s="$STORM" ;; real) s="$REAL" ;; build) s="$BUILD" ;; build-tmp) s="$BUILDTMP" ;; esac
    # Rotate the order each run so drift does not favour one variant.
    k=0
    for _ in $VARIANTS; do
      idx=$(( (k + i) % NV + 1 )); v="${!idx}"
      echo "$w $v $ROUND.$i $(timed "$(name "$v")" "$s")" >> "$OUT"
      k=$((k+1))
    done
  done
  echo "round $ROUND/$ROUNDS run $i/$RUNS done ($(uptime | sed 's/.*load averages*: //'))" >&2
done
for v in $VARIANTS; do
  "$BIN" activity show "$(name "$v")" --json > "$WORK/$v.jsonl" 2>/dev/null || true
done
# Host CPU time of each sandbox's supervisor and VM process (vCPUs and
# the VMM's device threads), informational: what B costs on the host.
for v in $VARIANTS; do
  sup="$(ps -eo pid=,args= | awk -v n="$(name "$v")" '$0 ~ n && /__supervise/ && !p {print $1; p=1}')" || true
  [ -n "$sup" ] || continue
  echo "info host cpu $v: supervisor $(ps -o time= -p "$sup" | tr -d ' '), VM process $(ps -o time= --ppid "$sup" 2>/dev/null | tr -d ' ' | paste -sd+ -)" >&2
done
remove_all
done

python3 - "$OUT" "$WORK" "$VARIANTS" <<'PY'
import json, os, statistics, sys
out, work, variants = sys.argv[1], sys.argv[2], sys.argv[3].split()
rows = [l.split() for l in open(out) if len(l.split()) == 4]
fail = []
def need(c, what):
    print(("PASS " if c else "FAIL ") + what)
    if not c: fail.append(what)
def times(w, v):
    return sorted(int(r[3]) for r in rows if r[0] == w and r[1] == v)
need(all(int(r[3]) >= 0 for r in rows), "every timed run succeeded")
labels = {"storm": "exec storm (2000 execs; worst case, not gated)",
          "real": "Python compileall of the stdlib + 300 subprocesses",
          "build": "C build, 240 files, make -j2, project dir",
          "build-tmp": "C build in /tmp (every write watched; not gated)"}
lines = ["| Workload | Variant | Median | p25-p75 | min-max | Overhead vs A |", "|---|---|---|---|---|---|"]
for w in ["storm", "real", "build", "build-tmp"]:
    base = statistics.median(times(w, "A"))
    for v in variants:
        t = times(w, v)
        q = statistics.quantiles(t, n=4) if len(t) >= 2 else [t[0]] * 3
        med = statistics.median(t)
        pct = (med / base - 1) * 100
        lines.append(f"| {labels[w]} | {v} | {med:.0f} ms | {q[0]:.0f}-{q[2]:.0f} | {t[0]}-{t[-1]} | {pct:+.1f} % |")
        if v == "A2":
            print(f"info {w}: two identical proc-off sandboxes differ by {pct:+.1f} % (noise floor)")
# Per round (fresh sandboxes each): every round is gated; mean and spread
# over the rounds are reported.
rounds = sorted({r[2].split(".")[0] for r in rows}, key=int)
def per_round(w, v):
    out = []
    for k in rounds:
        a = [int(r[3]) for r in rows if r[0] == w and r[1] == "A" and r[2].split(".")[0] == k]
        b = [int(r[3]) for r in rows if r[0] == w and r[1] == v and r[2].split(".")[0] == k]
        if a and b:
            out.append((statistics.median(b) / statistics.median(a) - 1) * 100)
    return out
lines += ["", "| Workload | Variant | " + " | ".join(f"Round {k}" for k in rounds) + " | Mean | Spread |",
          "|---|---|" + "---|" * len(rounds) + "---|---|"]
for w in ["storm", "real", "build", "build-tmp"]:
    for v in variants:
        if v == "A":
            continue
        pr = per_round(w, v)
        lines.append(f"| {labels[w]} | {v} | " + " | ".join(f"{x:+.1f} %" for x in pr)
                     + f" | {statistics.mean(pr):+.1f} % | {min(pr):+.1f} to {max(pr):+.1f} |")
        if v == "B" and w in ("real", "build"):
            for k, x in zip(rounds, pr):
                need(x <= 5.0, f"{w}, round {k}: shipped sensor overhead {x:+.1f} % within the 5 % budget")
            print(f"info {w}: B mean {statistics.mean(pr):+.1f} %, spread {min(pr):+.1f} to {max(pr):+.1f} over {len(pr)} rounds")
# The sensor ran where it should, and only there.
for v in variants:
    ev = [json.loads(l) for l in open(os.path.join(work, f"{v}.jsonl"))] if os.path.exists(os.path.join(work, f"{v}.jsonl")) else []
    started = any(e["kind"] == "sensor.start" and e.get("source") == "proc" for e in ev)
    n = sum(1 for e in ev if e["kind"].startswith(("proc.", "fs.local.")))
    lost = sum(int(e.get("count", 0)) for e in ev if e["kind"] == "sensor.lost" and e.get("source") == "proc")
    print(f"info {v}: kernel sensor {'on' if started else 'off'}, {n} proc/fs.local events, {lost} lost")
    need(started == (v not in ("A", "A2")), f"{v}: kernel sensor {'off' if v in ('A', 'A2') else 'on'} as intended")
table = "\n".join(lines) + "\n"
open("sensor-overhead.md", "w").write(table)
print(table)
sys.exit(1 if fail else 0)
PY
echo "PASS: kernel sensor overhead ($(ks_mode) mode)"
