#!/usr/bin/env bash
# Where the kernel sensor's overhead goes (design 2026-12-21 §7 item 5): the
# workloads of sensor-overhead.sh, plus an output pipe like the one the
# exec-throughput gate streams, timed inside ONE proc-off guest (so no
# between-sandbox noise) in these variants, rotated each run:
#   none   nothing loaded (as the gate's baseline A)
#   cg     none, in a child cgroup with the controllers the guest init
#          enables for a monitored sandbox (cpu, cpuset, pids)
#   bpf    every sensor program attached by ksensor-runcount's profile mode
#          (watched directories filled, ring buffer drained every 20 ms, as
#          the relay does; nothing forwarded to the host)
#   bpfcg  bpf, in the child cgroup
#   extra  KSENSOR_PROFILE_VARIANTS="name=prog1,prog2 ..." (bpf without
#          those programs)
#   relay  a second proc-off guest running the real relay
#          (`exec-agent monitor --to-file /dev/null`: it loads and attaches
#          the sensor, fills the watched directories, drains the ring and
#          frames every record, but nothing reaches the host)
# The gate's B minus relay is what the host transport (vsock, supervisor)
# adds; relay minus bpf is the relay's own cost.
# A last pass with kernel.bpf_stats_enabled=1 prints each program's run
# count and run time per workload. Informational: it gates nothing, and
# fails only when a run fails.
#
# Usage: ksensor-profile.sh <nanosb binary> [runs]
# Needs what ksensor-runcount.sh needs. Writes ksensor-profile.md.
set -euo pipefail
BIN="${1:?usage: ksensor-profile.sh <nanosb binary> [runs]}"
RUNS="${2:-7}"
ROOT="$(cd "$(dirname "$0")/../../../.." && pwd)"
HERE="$ROOT/runtime/scripts/ci/monitoring"
. "$HERE/lib-ksensor.sh"
. "$HERE/overhead-workloads.sh"
NAME="ksprof-$$"
RNAME="ksprof-relay-$$"
HOME_DIR="${NANOSB_HOME:-$HOME/.nanosandbox}"
ARCH="$(ks_arch)"
WORK="$(mktemp -d)"
cleanup() { for n in "$NAME" "$RNAME"; do "$BIN" rm -f "$n" >/dev/null 2>&1 || true; done; rm -rf "$WORK"; }
trap cleanup EXIT

TC="${KSENSOR_EBPF_TOOLCHAIN:-$(sed -n 's/^channel = "\(.*\)"/\1/p' "$ROOT/guest/crates/ksensor-ebpf/rust-toolchain.toml")}"
(cd "$ROOT/guest/crates/ksensor-ebpf" &&
  RUSTC="$(rustup which rustc --toolchain "$TC")" RUSTFLAGS="--cfg bpf_target_arch=\"$ARCH\" -C debuginfo=2 -C link-arg=--btf" \
    rustup run "$TC" cargo build --quiet --locked --release --target bpfel-unknown-none -Z build-std=core \
    --target-dir "$WORK/ebpf")
HTC="${KSENSOR_RUNCOUNT_TOOLCHAIN:-stable}"
(cd "$HERE/ksensor-runcount" &&
  RUSTC="$(rustup which rustc --toolchain "$HTC")" RUSTFLAGS="-C linker=rust-lld" rustup run "$HTC" cargo build --quiet --release \
    --target "$ARCH-unknown-linux-musl" --target-dir "$WORK/helper")

printf 'layers:\n  proc: false\n' >"$WORK/policy.yml"
for n in "$NAME" "$RNAME"; do
  NANOSB_MONITOR_POLICY="$WORK/policy.yml" "$BIN" run --name "$n" --exec --detach --run-as-root \
    --cpus 2 --memory 2048 --timeout 7200 docker.io/library/python:3.12-alpine sleep 7100 >/dev/null
done
for n in "$NAME" "$RNAME"; do
  ks_wait_exec "$BIN" "$n"
  "$BIN" exec "$n" --shell -- "$SETUP" | grep setup-ok >/dev/null || { echo "FAIL: setup in $n"; exit 1; }
done

AGENT="$HOME_DIR/sandboxes/$NAME/agent"
cp "$WORK/ebpf/bpfel-unknown-none/release/ksensor-ebpf" "$AGENT/ks.o"
cp "$WORK/helper/$ARCH-unknown-linux-musl/release/ksensor-runcount" "$AGENT/"
PIPE='yes 0123456789abcdef | head -c 268435456 >/dev/null'
{
  printf 'storm\t%s\n' "$STORM"
  printf 'real\t%s\n' "$REAL"
  printf 'build\t%s\n' "$BUILD"
  printf 'build-tmp\t%s\n' "$BUILDTMP"
  printf 'pipe\t%s\n' "$PIPE"
} >"$AGENT/workloads.tsv"
RAGENT="$HOME_DIR/sandboxes/$RNAME/agent"
cp "$AGENT/ksensor-runcount" "$AGENT/workloads.tsv" "$RAGENT/"
# The real relay, detached; it stays (the sensor refuses signals to it).
"$BIN" exec "$RNAME" --shell -- 'setsid /.nanosb-bin/exec-agent monitor --to-file /dev/null 3 3>/tmp/relay-ready \
  </dev/null >/tmp/relay.log 2>&1 &
  for i in $(seq 1 100); do [ -s /tmp/relay-ready ] && break; sleep 0.2; done
  [ -s /tmp/relay-ready ] && echo relay-ok || cat /tmp/relay.log' | grep relay-ok >/dev/null || { echo "FAIL: relay start"; exit 1; }
"$BIN" exec "$NAME" --shell -- '
  grep -q " /sys/fs/cgroup cgroup2 " /proc/mounts || mount -t cgroup2 none /sys/fs/cgroup
  echo "+cpu +cpuset +pids" > /sys/fs/cgroup/cgroup.subtree_control
  mkdir -p /sys/fs/cgroup/nsb-prof && echo cg-ok' | grep cg-ok >/dev/null || { echo "FAIL: cgroup set-up"; exit 1; }

VARIANTS="none cg bpf bpfcg relay"
for kv in ${KSENSOR_PROFILE_VARIANTS:-}; do VARIANTS="$VARIANTS ${kv%%=*}"; done
set -- $VARIANTS
NV=$#
OUT="$WORK/times.txt"
: >"$OUT"
one() {  # variant [stats]
  local env="RC_PROFILE=/agent/workloads.tsv" cg="" box="$NAME"
  case "$1" in
    relay) env="$env RC_ATTACH=0"; box="$RNAME" ;;
    none) env="$env RC_ATTACH=0" ;;
    cg) env="$env RC_ATTACH=0"; cg=1 ;;
    bpf) ;;
    bpfcg) cg=1 ;;
    *) for kv in ${KSENSOR_PROFILE_VARIANTS:-}; do [ "${kv%%=*}" = "$1" ] && env="$env RC_SKIP=${kv#*=}"; done ;;
  esac
  [ -n "${2:-}" ] && env="$env RC_STATS=1"
  "$BIN" exec "$box" --shell -- "${cg:+echo \$\$ > /sys/fs/cgroup/nsb-prof/cgroup.procs;} exec env $env /agent/ksensor-runcount /agent/ks.o"
}
one none >/dev/null   # warm-up: page cache, pyc files, the compiler
one relay >/dev/null
for i in $(seq 1 "$RUNS"); do
  k=0
  for _ in $VARIANTS; do
    idx=$(( (k + i) % NV + 1 )); v="${!idx}"
    one "$v" | sed -n "s/^time\t/$v\t$i\t/p" >>"$OUT"
    k=$((k+1))
  done
  echo "run $i/$RUNS done" >&2
done
one bpfcg stats >"$WORK/stats.txt"

python3 - "$OUT" "$WORK/stats.txt" "$VARIANTS" <<'PY'
import statistics, sys
times, stats, variants = sys.argv[1], sys.argv[2], sys.argv[3].split()
rows = [l.rstrip("\n").split("\t") for l in open(times) if l.count("\t") == 3]
bad = [r for r in rows if int(r[3]) < 0]
work = ["storm", "real", "build", "build-tmp", "pipe"]
lines = ["| Workload | Variant | Median | p25-p75 | vs none |", "|---|---|---|---|---|"]
for w in work:
    t = lambda v: sorted(int(r[3]) for r in rows if r[0] == v and r[2] == w)
    base = statistics.median(t("none"))
    for v in variants:
        x = t(v)
        q = statistics.quantiles(x, n=4) if len(x) >= 2 else [x[0]] * 3
        m = statistics.median(x)
        lines.append(f"| {w} | {v} | {m:.0f} ms | {q[0]:.0f}-{q[2]:.0f} | {(m / base - 1) * 100:+.1f} % |")
out = ["## Workload times, one proc-off guest", ""] + lines + [""]
st = [l.rstrip("\n").split("\t") for l in open(stats) if l.startswith("stat\t")]
tm = {l.split("\t")[1]: int(l.split("\t")[2]) for l in open(stats) if l.startswith("time\t")}
for w in work:
    ps = sorted(((int(r[4]), int(r[3]), r[2]) for r in st if r[1] == w), reverse=True)
    total = sum(p[0] for p in ps)
    out += [f"## Programs during `{w}` ({tm.get(w, -1)} ms with stats on; BPF total {total / 1e6:.1f} ms)", "",
            "| Program | Runs | Total ms | ns/run | Share |", "|---|---|---|---|---|"]
    for ns, n, p in ps[:15]:
        out.append(f"| {p} | {n} | {ns / 1e6:.2f} | {ns // max(n, 1)} | {ns / max(total, 1) * 100:.0f} % |")
    out.append("")
text = "\n".join(out)
open("ksensor-profile.md", "w").write(text + "\n")
print(text)
for l in open(stats):
    if l.startswith("records\t"):
        print("info records drained in the stats pass:", l.split("\t")[1].strip())
if bad:
    print("FAIL: runs that failed:", bad)
    sys.exit(1)
PY
echo "PASS: kernel sensor profile ($(ks_mode) mode)"
