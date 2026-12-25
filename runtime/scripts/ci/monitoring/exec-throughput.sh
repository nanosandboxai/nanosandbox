#!/usr/bin/env bash
# Throughput gate for exec output (plan 2 task 3; design 2026-12-21 §2):
# bulk `nanosb exec` output streamed out of the guest, every variant once
# per run i in rotating order, compared per round by the median of the
# paired ratios t_v,i / t_base,i (21 runs per round by default):
#   RAW  unmonitored (`--no-monitor`: clients talk to libkrun's socket)
#   A    monitored, proc layer off (recording exec proxy, no kernel sensor)
#   B    monitored, every layer on (proxy + exec tap + the eBPF sensor)
# Gates: B loses at most 3 % against RAW (all monitoring) and against A
# (the kernel sensor alone), in every round; the per-round losses, their
# mean and spread are reported.
#
# Between-sandbox noise: fresh sandboxes in each of SENSOR_OVERHEAD_ROUNDS
# rounds (default 1; runs per round = [runs]), and a second "A2" (as A)
# shows how far two identical sandboxes differ.
#
# Extra variants (temporary sensor builds) run alongside:
# SENSOR_OVERHEAD_VARIANTS="C=<guest-bin dir> D=<dir>" (NANOSB_GUEST_BIN_DIR
# of each); reported against A, not gated.
#
# Usage: exec-throughput.sh <nanosb binary> [MiB per run] [runs]
set -euo pipefail
BIN="${1:?usage: exec-throughput.sh <nanosb binary> [MiB] [runs]}"
MIB="${2:-256}"
RUNS="${3:-21}"
BYTES=$((MIB * 1024 * 1024))
HERE="$(cd "$(dirname "$0")" && pwd)"
. "$HERE/lib-ksensor.sh"
WORK="$(mktemp -d)"
ROUNDS="${SENSOR_OVERHEAD_ROUNDS:-1}"
VARIANTS="RAW A A2 B"
# More cgroup-only variants (informational): THROUGHPUT_CG_VARIANTS="name=+ctl,+ctl ..."
# is A with the exec agent moved into a child cgroup with those controllers
# enabled ("none": no controller); e.g. ACG="+cpu,+cpuset,+pids" is what
# the guest init enabled for every monitored sandbox before 2026-12-24.
CGV="${THROUGHPUT_CG_VARIANTS:-}"
for kv in ${THROUGHPUT_CG_VARIANTS:-}; do VARIANTS="$VARIANTS ${kv%%=*}"; done
# One sandbox of the default 2 vCPUs per variant on a 4-core runner, only
# one streaming at a time: above the host's default CPU budget for
# admission (8 there).
for kv in ${THROUGHPUT_LAYER_VARIANTS:-}; do VARIANTS="$VARIANTS ${kv%%=*}"; done
nv=0; for _ in $VARIANTS ${SENSOR_OVERHEAD_VARIANTS:-}; do nv=$((nv + 1)); done
export NANOSB_CPU_BUDGET="${NANOSB_CPU_BUDGET:-$((nv * 2 + 2))}"
export NANOSB_MAX_VMS="${NANOSB_MAX_VMS:-$((nv + 1))}"
# Layer-off variants (informational): THROUGHPUT_LAYER_VARIANTS="name=net,fs ..."
# is A (proc off) with those monitoring layers off as well; reported against
# RAW, to split the cost of all monitoring by layer.
layers_of() { for kv in ${THROUGHPUT_LAYER_VARIANTS:-}; do [ "${kv%%=*}" = "$1" ] && { echo "${kv#*=}"; return 0; }; done; return 0; }
cg_of() { for kv in $CGV; do [ "${kv%%=*}" = "$1" ] && { echo "${kv#*=}"; return 0; }; done; return 0; }
for kv in ${SENSOR_OVERHEAD_VARIANTS:-}; do VARIANTS="$VARIANTS ${kv%%=*}"; done
ROUND=1
name() { echo "tput-$1-$ROUND-$$"; }
remove_all() { for v in $VARIANTS; do "$BIN" rm -f "$(name "$v")" >/dev/null 2>&1 || true; done; }
cleanup() { remove_all; rm -rf "$WORK"; }
trap cleanup EXIT

mkdir -p "$WORK/policy"; chmod 700 "$WORK/policy"
printf 'layers:\n  proc: false\n' > "$WORK/policy/proc-off.yml"; chmod 600 "$WORK/policy/proc-off.yml"
IMG=docker.io/library/alpine:latest
# One run: microseconds to stream $BYTES of text out of the guest; checks
# the count.
run_once() {
  local start end got
  start=$(python3 -c "import time; print(time.time_ns())")
  got=$("$BIN" exec "$1" --shell -- "yes 0123456789abcdef | head -c $BYTES" | wc -c)
  end=$(python3 -c "import time; print(time.time_ns())")
  [ "$got" -eq "$BYTES" ] || { echo "FAIL: $1 returned $got of $BYTES bytes" >&2; exit 1; }
  echo $(( (end - start) / 1000 ))
}

OUT="exec-throughput.txt"
: > "$OUT"
set -- $VARIANTS
NV=$#
for ROUND in $(seq 1 "$ROUNDS"); do
for v in $VARIANTS; do
  dir=""
  for kv in ${SENSOR_OVERHEAD_VARIANTS:-}; do [ "${kv%%=*}" = "$v" ] && dir="${kv#*=}"; done
  case "$v" in
    RAW) "$BIN" run --name "$(name RAW)" --exec --detach --no-monitor --memory 1024 --timeout 3600 "$IMG" sleep 3500 >/dev/null ;;
    A | A2) NANOSB_MONITOR_POLICY="$WORK/policy/proc-off.yml" "$BIN" run --name "$(name "$v")" --exec --detach --memory 1024 --timeout 3600 "$IMG" sleep 3500 >/dev/null ;;
    B) "$BIN" run --name "$(name B)" --exec --detach --memory 1024 --timeout 3600 "$IMG" sleep 3500 >/dev/null ;;
    *) if [ -n "$(layers_of "$v")" ]; then
         pol="$WORK/policy/$v.yml"
         { printf 'layers:\n  proc: false\n'; for l in $(layers_of "$v" | tr ',' ' '); do printf '  %s: false\n' "$l"; done; } > "$pol"; chmod 600 "$pol"
         NANOSB_MONITOR_POLICY="$pol" "$BIN" run --name "$(name "$v")" --exec --detach --memory 1024 --timeout 3600 "$IMG" sleep 3500 >/dev/null
         continue
       fi
       if [ -n "$(cg_of "$v")" ]; then
         NANOSB_MONITOR_POLICY="$WORK/policy/proc-off.yml" "$BIN" run --name "$(name "$v")" --exec --detach --memory 1024 --timeout 3600 "$IMG" sleep 3500 >/dev/null
         continue
       fi
       NANOSB_GUEST_BIN_DIR="$dir" "$BIN" run --name "$(name "$v")" --exec --detach --memory 1024 --timeout 3600 "$IMG" sleep 3500 >/dev/null ;;
  esac
done
for v in $VARIANTS; do ks_wait_exec "$BIN" "$(name "$v")"; done
# Cgroup-only variants (THROUGHPUT_CG_VARIANTS; informational, not gated):
# A with the exec agent, and so its sessions, in a child cgroup.
for v in $VARIANTS; do
  ctl="$(cg_of "$v")"; [ -n "$ctl" ] || continue
  [ "$ctl" = none ] && ctl="" || ctl="$(echo "$ctl" | tr ',' ' ')"
  "$BIN" exec "$(name "$v")" --shell -- "grep -q ' /sys/fs/cgroup cgroup2 ' /proc/mounts || mount -t cgroup2 none /sys/fs/cgroup;
    [ -z '$ctl' ] || echo '$ctl' > /sys/fs/cgroup/cgroup.subtree_control; mkdir -p /sys/fs/cgroup/t;
    for p in /proc/[0-9]*; do case \"\$(tr '\\0' ' ' < \$p/cmdline 2>/dev/null)\" in */exec-agent\\ boot*|*/exec-agent\\ 1024*) [ \"\${p#/proc/}\" != 1 ] && echo \${p#/proc/} > /sys/fs/cgroup/t/cgroup.procs;; esac; done;
    echo $v: \$(cat /sys/fs/cgroup/cgroup.subtree_control) moved \$(wc -l < /sys/fs/cgroup/t/cgroup.procs)" >&2
done

# Where an exec session runs (informational): its cgroup, and the
# controllers on the cgroup root it sees.
for v in $VARIANTS; do
  echo "info cgroup $v: $("$BIN" exec "$(name "$v")" --shell -- 'echo "$(cat /proc/self/cgroup) ctl=[$(cat /sys/fs/cgroup/cgroup.subtree_control 2>/dev/null)] agent=$(cat /proc/$PPID/cgroup)"' 2>&1 | tr '\n' ' ')" >&2
done
for v in $VARIANTS; do run_once "$(name "$v")" >/dev/null; done   # warm-up
# Guest CPU accounting (user, system, steal ticks of /proc/stat) and, in B,
# the relay's own CPU time, before and after the round: informational, to
# tell where a loss goes.
guest_cpu() {
  "$BIN" exec "$1" --shell -- 'set -- $(head -1 /proc/stat); echo "user=$2 sys=$4 idle=$5 steal=$9";
    for p in /proc/[0-9]*; do case "$(tr "\0" " " < $p/cmdline 2>/dev/null)" in *exec-agent\ monitor*)
      set -- $(cat $p/stat); echo "relay utime=${14} stime=${15}";; esac; done' 2>/dev/null | tr '\n' ' '
}
for v in $VARIANTS; do echo "info round $ROUND before: $v $(guest_cpu "$(name "$v")")" >&2; done
for i in $(seq 1 "$RUNS"); do
  k=0
  for _ in $VARIANTS; do
    idx=$(( (k + i) % NV + 1 )); v="${!idx}"
    # The other sandboxes are paused while one streams: idle VMs (timers,
    # heartbeats, their supervisors) otherwise share the 4-core host with
    # the measured one, which made identical sandboxes differ by up to 8 %
    # per round. The measured sandbox itself is unchanged.
    for o in $VARIANTS; do [ "$o" = "$v" ] || "$BIN" pause "$(name "$o")" >/dev/null; done
    echo "$v $ROUND.$i $(run_once "$(name "$v")")" >> "$OUT"
    for o in $VARIANTS; do [ "$o" = "$v" ] || "$BIN" resume "$(name "$o")" >/dev/null; done
    k=$((k+1))
  done
done
for v in $VARIANTS; do echo "info round $ROUND after: $v $(guest_cpu "$(name "$v")")" >&2; done
for v in $VARIANTS; do
  sup="$(ps -eo pid=,args= | awk -v n="$(name "$v")" '$0 ~ n && /__supervise/ && !p {print $1; p=1}')" || true
  [ -n "$sup" ] && echo "info host cpu $v: supervisor $(ps -o time= -p "$sup" | tr -d ' '), VM process $(ps -o time= --ppid "$sup" 2>/dev/null | tr -d ' ' | paste -sd+ -)" >&2
done
for v in $VARIANTS; do
  ks_stop "$BIN" "$(name "$v")"
  "$BIN" activity show "$(name "$v")" --json > "$WORK/$v.jsonl" 2>/dev/null || : > "$WORK/$v.jsonl"
done
remove_all
done

LAYER_VARIANTS="${THROUGHPUT_LAYER_VARIANTS:-}" CG_NAMES="$(for kv in $CGV; do printf '%s ' "${kv%%=*}"; done)" python3 - "$OUT" "$WORK" "$VARIANTS" "$BYTES" "$RUNS" <<'PY'
import json, os, statistics, sys
out, work, variants, size, runs = sys.argv[1], sys.argv[2], sys.argv[3].split(), int(sys.argv[4]), int(sys.argv[5])
rows = [l.split() for l in open(out) if len(l.split()) == 3]
fail = []
def need(c, what):
    print(("PASS " if c else "FAIL ") + what)
    if not c: fail.append(what)
secs = {v: sorted(int(r[2]) / 1e6 for r in rows if r[0] == v) for v in variants}
mbs = {v: size / statistics.median(secs[v]) / 1e6 for v in variants}
lines = ["| Variant | Median MB/s | p25-p75 (s) | min-max (s) | Loss vs RAW | Loss vs A |", "|---|---|---|---|---|---|"]
for v in variants:
    t = secs[v]
    q = statistics.quantiles(t, n=4)
    lr = (mbs["RAW"] - mbs[v]) / mbs["RAW"] * 100
    la = (mbs["A"] - mbs[v]) / mbs["A"] * 100
    lines.append(f"| {v} | {mbs[v]:.1f} | {q[0]:.2f}-{q[2]:.2f} | {t[0]:.2f}-{t[-1]:.2f} | {lr:+.2f} % | {la:+.2f} % |")
print("\n".join(lines))
print(f"info two identical proc-off sandboxes differ by {(mbs['A'] - mbs['A2']) / mbs['A'] * 100:+.2f} % (noise floor)")
open("exec-throughput.md", "w").write("\n".join(lines) + "\n")
lv = {kv.split("=")[0]: kv.split("=")[1].split(",") for kv in os.environ.get("LAYER_VARIANTS", "").split() if "=" in kv}
for v in variants:
    if v == "RAW":
        continue
    if v in lv:
        print(f"info {v}: layers off: proc, {', '.join(lv[v])}")
        continue
    ev = [json.loads(l) for l in open(os.path.join(work, f"{v}.jsonl"))]
    closes = [e for e in ev if e["kind"] == "exec.session.close" and e.get("stdout_bytes", 0) >= size]
    lost = sum(1 for e in ev if e["kind"] == "sensor.lost" and e.get("source") == "exec")
    need(len(closes) >= runs, f"{v}: bulk sessions of the last round went through the proxy and were counted ({len(closes)})")
    need(lost == 0, f"{v}: no exec chunks lost by the decoder ({lost} loss events)")
    started = any(e["kind"] == "sensor.start" and e.get("source") == "proc" for e in ev)
    off = v in ("A", "A2") or v in os.environ.get("CG_NAMES", "").split()
    need(started == (not off), f"{v}: kernel sensor {'off' if off else 'on'} as intended")
# Per round (fresh sandboxes each): every round is gated; mean and spread
# over the rounds are reported.
rounds = sorted({r[1].split(".")[0] for r in rows}, key=int)
def loss(base, v, k):
    # Paired: run i of the round streams every variant back to back
    # (rotating order), so t_v,i / t_base,i cancels what drifts over the
    # round on a shared host; the round's ratio is the median of those.
    # Throughput loss = 1 - t_base / t_v, as before.
    by = {}
    for r in rows:
        if r[1].split(".")[0] == k:
            by.setdefault(r[1], {})[r[0]] = int(r[2])
    q = statistics.median(x[v] / x[base] for x in by.values() if v in x and base in x)
    return (1 - 1 / q) * 100
table = ["", "| Loss | " + " | ".join(f"Round {k}" for k in rounds) + " | Mean | Spread |",
         "|---|" + "---|" * len(rounds) + "---|---|"]
for base, v, what in [("RAW", "B", "all monitoring (B vs RAW)"), ("A", "B", "kernel sensor (B vs A)"),
                      ("A", "A2", "noise floor (A2 vs A)")] + [("RAW", kv.split("=")[0], f"monitoring without proc, {kv.split('=')[1]} ({kv.split('=')[0]} vs RAW)") for kv in os.environ.get("LAYER_VARIANTS", "").split() if "=" in kv] + [("A", v, f"cgroup only ({v} vs A)") for v in variants if v not in ("RAW", "A", "A2", "B") and v in os.environ.get("CG_NAMES", "").split()]:
    pr = [loss(base, v, k) for k in rounds]
    table.append(f"| {what} | " + " | ".join(f"{x:+.2f} %" for x in pr)
                 + f" | {statistics.mean(pr):+.2f} % | {min(pr):+.2f} to {max(pr):+.2f} |")
    if v == "B":
        for k, x in zip(rounds, pr):
            need(x <= 3.0, f"round {k}: throughput loss, {what}, {x:.2f} % within the 3 % gate")
        print(f"info {what}: mean {statistics.mean(pr):+.2f} %, spread {min(pr):+.2f} to {max(pr):+.2f} over {len(pr)} rounds")
print("\n".join(table))
open("exec-throughput.md", "a").write("\n".join(table) + "\n")
sys.exit(1 if fail else 0)
PY
echo "PASS: exec output throughput ($(ks_mode) mode)"
