#!/usr/bin/env bash
# The sandbox fails closed on a broken kernel-sensor relay (design
# 2026-12-21 §4.3–4.4, rulings R16/R17, Task 7): test builds of the exec
# agent make the relay fail on cue (NANOSB_RELAY_TEST, compiled in only for
# these builds), 10 s after its ready byte or before it, while the workload
# writes /agent/ran first and then keeps writing to /tmp. Each sandbox must
# end in state error, exit code 1, with the cause recorded first and its log
# chain intact:
#   error        an Error frame          -> sensor.dead (relay error)
#   exit         the relay exits         -> sensor.dead; the guest init
#                stops the VM within 1 s of the relay's end
#   vanish       the relay ends like an uncatchable SIGKILL (no handler,
#                no socket shutdown) -> the same, within 1 s
#                (both measured from the relay's end, 10 s after its first
#                heartbeat = the proc sensor.start event, to the VM's exit
#                in supervisor.log)
#   freeze       the relay stops itself (SIGSTOP, ticks included) -> init's
#                watchdog stops the VM (122) 2.5 s after the relay's last
#                tick: measured, between 2 and 3.5 s of the relay's stop
#   hang         no more frames          -> sensor.gap (heartbeat)
#   noheartbeat  records, no heartbeats  -> sensor.gap (heartbeat)
#   nohello      dials the host too late -> coverage.missing (no relay); the
#                workload never runs (no /agent/ran)
#   early        exits before ready      -> coverage.missing; the guest init
#                stops the VM at once, the workload never runs
#   nofifo       the tick thread's SCHED_FIFO request is refused (as on a
#                kernel with RT_GROUP_SCHED once the cpu controller is on)
#                -> the relay's start fails before the ready byte with that
#                cause recorded (sensor.dead, relay error); the workload
#                never runs
#   nocpu        a Docker-mode sandbox (the only kind whose init turns the
#                cpu controller on: user decision 2026-12-24, "cpu only with
#                Docker") where the cpu controller cannot be enabled (bound
#                to a cgroup v1 hierarchy by the hook; on a kernel with
#                RT_GROUP_SCHED the realtime tick thread has the same
#                effect) -> the guest init names it on the console and stops
#                the VM (122) before the workload starts. Without Docker the
#                controller is not asked for and the relay runs without
#                cpu.weight (relay-cgroup-e2e, view)
# Then init's own 30 s ready deadline (fork init, KRUN_MONITOR): a nohello
# sandbox whose supervisor is frozen (SIGSTOP) is still stopped by the guest
# init about 30 s after the VM's start; once thawed, the supervisor reads
# exit code 122 as a monitoring failure (coverage.missing).
# Runs in the rootfs mode of NANOSB_OCI_ROOTFS.
#
# The test agents come from RELAY_TEST_AGENTS (a directory with
# exec-agent.<mode> files) or are built here (needs what the exec agent
# build needs: the eBPF toolchain and the <arch>-unknown-linux-musl target).
#
# Usage: relay-failure-e2e.sh <nanosb binary>
set -euo pipefail
BIN="${1:?usage: relay-failure-e2e.sh <nanosb binary>}"
HERE="$(cd "$(dirname "$0")" && pwd)"
. "$HERE/lib-ksensor.sh"
ROOT="$(cd "$HERE/../../../.." && pwd)"
HOME_DIR="${NANOSB_HOME:-$HOME/.nanosandbox}"
MODES="error exit vanish freeze hang noheartbeat nohello early nofifo nocpu"
WORK="$(mktemp -d)"
cleanup() {
  [ -n "${SUP:-}" ] && kill -CONT "$SUP" 2>/dev/null || true
  for m in $MODES initwait; do "$BIN" rm -f "relayfail-$m-$$" >/dev/null 2>&1 || true; done
  rm -rf "$WORK"
}
trap cleanup EXIT

AGENTS="${RELAY_TEST_AGENTS:-}"
if [ -z "$AGENTS" ]; then
  AGENTS="$WORK/agents"; mkdir -p "$AGENTS"
  arch="$(ks_arch)"
  tc="$(sed -n 's/^channel = "\(.*\)"/\1/p' "$ROOT/rust-toolchain.toml")"
  for m in $MODES; do
    (cd "$ROOT/guest/crates/exec-agent" &&
      NANOSB_RELAY_TEST="$m" RUSTC="$(rustup which rustc --toolchain "$tc")" RUSTFLAGS="-C linker=rust-lld" \
        rustup run "$tc" cargo build --quiet --release --target "$arch-unknown-linux-musl" --target-dir "$WORK/target") >&2
    cp "$WORK/target/$arch-unknown-linux-musl/release/exec-agent" "$AGENTS/exec-agent.$m"
  done
fi
# In batches (RELAY_FAILURE_BATCH, default 3): the host's admission control
# refuses more concurrent sandboxes than its CPU budget allows (4 on a
# 4-core CI runner), and every case runs until the failure stops it.
start_case() {
  m="$1"
  mkdir -p "$WORK/bin-$m"
  cp "$AGENTS/exec-agent.$m" "$WORK/bin-$m/exec-agent"
  if [ "$m" = nocpu ]; then
    # Docker mode, through the spec front door (the cpu controller is only
    # asked for with Docker).
    cat > "$WORK/nocpu.spec.json" <<'EOF'
{
  "name": "relayfail-nocpu",
  "image": "docker.io/library/docker:27-dind",
  "cpus": 2,
  "memory_mb": 1024,
  "timeout_secs": 300,
  "command": "/bin/sh",
  "command_args": ["-c", "echo ran > /agent/ran; while :; do echo x > /tmp/loop; sleep 0.3; done"],
  "docker": {"enabled": true, "data_size_bytes": 1073741824}
}
EOF
    NANOSB_GUEST_BIN_DIR="$WORK/bin-$m" "$BIN" supervise --name "relayfail-$m-$$" --spec "$WORK/nocpu.spec.json" > "$WORK/$m.run" 2>&1 || true
    return
  fi
  NANOSB_GUEST_BIN_DIR="$WORK/bin-$m" "$BIN" run --name "relayfail-$m-$$" --exec --detach --memory 1024 --timeout 300 \
    docker.io/library/alpine:latest /bin/sh -c 'echo ran > /agent/ran; while :; do echo x > /tmp/loop; sleep 0.3; done' > "$WORK/$m.run" 2>&1 || true
}
collect_case() {
  m="$1"
  st="$HOME_DIR/sandboxes/relayfail-$m-$$/state.json"
  for _ in $(seq 1 90); do
    grep -q '"state": *"\(error\|stopped\)"' "$st" 2>/dev/null && break; sleep 1
  done
  cp "$st" "$WORK/$m.state" 2>/dev/null || { echo '{}' > "$WORK/$m.state"; echo "$m: no state; nanosb run said:"; cat "$WORK/$m.run"; }
  sed 's/\x1b\[[0-9;]*m//g' "$HOME_DIR/sandboxes/relayfail-$m-$$/logs/supervisor.log" > "$WORK/$m.log" 2>/dev/null || true
  "$BIN" activity show "relayfail-$m-$$" --json > "$WORK/$m.jsonl" 2>/dev/null || : > "$WORK/$m.jsonl"
  if "$BIN" activity verify "relayfail-$m-$$" >/dev/null 2>&1; then echo ok > "$WORK/$m.verify"; else echo bad > "$WORK/$m.verify"; fi
  if [ -e "$HOME_DIR/sandboxes/relayfail-$m-$$/agent/ran" ]; then echo yes > "$WORK/$m.ran"; else echo no > "$WORK/$m.ran"; fi
  cat "$HOME_DIR/sandboxes/relayfail-$m-$$"/logs/*.log > "$WORK/$m.all" 2>/dev/null || : > "$WORK/$m.all"
  "$BIN" stop "relayfail-$m-$$" >/dev/null 2>&1 || true
}
BATCH="${RELAY_FAILURE_BATCH:-3}"
set -- $MODES
while [ $# -gt 0 ]; do
  batch=""
  for _ in $(seq 1 "$BATCH"); do [ $# -gt 0 ] && { batch="$batch $1"; shift; }; done
  for m in $batch; do start_case "$m"; done
  for m in $batch; do collect_case "$m"; done
done

# Init's own ready deadline: freeze the supervisor so only the guest init can
# act, and time the VM process's end (a zombie of the frozen supervisor).
m=initwait
mkdir -p "$WORK/bin-$m"
cp "$AGENTS/exec-agent.nohello" "$WORK/bin-$m/exec-agent"
NANOSB_GUEST_BIN_DIR="$WORK/bin-$m" "$BIN" run --name "relayfail-$m-$$" --exec --detach --memory 1024 --timeout 300 \
  docker.io/library/alpine:latest /bin/sh -c 'echo ran > /agent/ran; sleep 280' > "$WORK/$m.run" 2>&1 &
RUNNER=$!
# The VM process (internal-boot-vm) and its parent, the supervisor; frozen
# only once the VM runs (image pull and rootfs set-up are done by then).
SUP=""; VM=""; deadline=$(( $(date +%s) + 180 ))
while [ "$(date +%s)" -lt "$deadline" ]; do
  read -r VM SUP < <(ps -axo pid=,ppid=,command= | awk -v n="relayfail-$m-$$" '
    $3 ~ /nanosb$/ && $4 == "__supervise" && $5 == n { sup[$1] = 1 }
    $4 == "internal-boot-vm" { vm[$1] = $2 }
    END { for (p in vm) if (vm[p] in sup) print p, vm[p] }') || true
  [ -n "$VM" ] && break
  sleep 0.1
done
[ -n "$VM" ] || { echo "FAIL initwait: the VM process never appeared" >&2; exit 1; }
kill -STOP "$SUP"
T0=$(python3 -c 'import time; print(time.time())')
VM_END=""
for _ in $(seq 1 900); do
  st="$(ps -o stat= -p "$VM" 2>/dev/null | tr -d ' ' || true)"
  case "$st" in "" | Z*) VM_END=$(python3 -c 'import time; print(time.time())'); break ;; esac
  sleep 0.1
done
kill -CONT "$SUP"; SUP=""
wait "$RUNNER" 2>/dev/null || true
st="$HOME_DIR/sandboxes/relayfail-$m-$$/state.json"
for _ in $(seq 1 90); do grep -q '"state": *"\(error\|stopped\)"' "$st" 2>/dev/null && break; sleep 1; done
cp "$st" "$WORK/$m.state" 2>/dev/null || echo '{}' > "$WORK/$m.state"
sed 's/\x1b\[[0-9;]*m//g' "$HOME_DIR/sandboxes/relayfail-$m-$$/logs/supervisor.log" > "$WORK/$m.log" 2>/dev/null || true
"$BIN" activity show "relayfail-$m-$$" --json > "$WORK/$m.jsonl" 2>/dev/null || : > "$WORK/$m.jsonl"
if "$BIN" activity verify "relayfail-$m-$$" >/dev/null 2>&1; then echo ok > "$WORK/$m.verify"; else echo bad > "$WORK/$m.verify"; fi
if [ -e "$HOME_DIR/sandboxes/relayfail-$m-$$/agent/ran" ]; then echo yes > "$WORK/$m.ran"; else echo no > "$WORK/$m.ran"; fi
if [ -n "$VM_END" ]; then python3 -c "print(round($VM_END - $T0, 2))" > "$WORK/$m.vmend"; else echo none > "$WORK/$m.vmend"; fi

python3 - "$WORK" "$MODES" "$(ks_mode)" <<'PY'
import datetime, json, os, re, sys
work, modes, mode = sys.argv[1], sys.argv[2].split(), sys.argv[3]
fail = []
def need(c, what):
    print(("PASS " if c else "FAIL ") + what)
    if not c: fail.append(what)
want = {"error": ("sensor.dead",), "exit": ("sensor.dead",), "vanish": ("sensor.dead",),
        "freeze": ("sensor.dead",),
        "hang": ("sensor.gap",),
        "noheartbeat": ("sensor.gap",), "nohello": ("coverage.missing",),
        "early": ("coverage.missing",), "initwait": ("coverage.missing",),
        "nofifo": ("sensor.dead",), "nocpu": ("sensor.dead",)}
never_ready = ("nohello", "early", "initwait", "nofifo", "nocpu")
def at(log, text):
    for line in log.splitlines():
        if text in line:
            return datetime.datetime.fromisoformat(line.split()[0].replace("Z", "+00:00"))
for m in modes + ["initwait"]:
    st = json.load(open(os.path.join(work, f"{m}.state")))
    ev = [json.loads(l) for l in open(os.path.join(work, f"{m}.jsonl")) if l.strip()]
    log = open(os.path.join(work, f"{m}.log")).read()
    cause = [e for e in ev if e["kind"] in want[m] and e.get("source") in ("proc", None)]
    need(st.get("state") == "error" and st.get("exit_code") == 1,
         f"{m}: the sandbox is stopped by the supervisor ({st.get('state')}, exit {st.get('exit_code')})")
    need(bool(cause), f"{m}: the cause is recorded ({[(e['kind'], e.get('reason')) for e in cause][:2]})")
    need("monitoring layer 'proc' is on but cannot run" in log, f"{m}: the supervisor names the proc layer")
    need(open(os.path.join(work, f"{m}.verify")).read().strip() == "ok", f"{m}: log chain intact")
    ran = open(os.path.join(work, f"{m}.ran")).read().strip() == "yes"
    if m in never_ready:
        need(not ran, f"{m}: the workload never ran (no /agent/ran)")
    else:
        need(ran, f"{m}: the workload ran (/agent/ran)")
        loops = [e for e in ev if e["kind"] == "fs.local.write" and "/tmp/loop" in e.get("paths", [])]
        need(bool(loops), f"{m}: the workload's writes were recorded until the failure ({len(loops)})")
    if m == "nofifo":
        said = [str(e.get("error", "")) + " " + str(e.get("reason", "")) for e in cause]
        need(any("SCHED_FIFO refused" in r for r in said),
             f"nofifo: the refused realtime tick thread is named ({said[:1]})")
        # No check of init's 122 here: the supervisor acts on the Error
        # frame at once and may stop the VM first (`early` covers init's
        # own stop for a relay that exits before its ready byte).
    if m == "nocpu":
        console = open(os.path.join(work, "nocpu.all"), errors="replace").read()
        need("cgroup controller cpu not enabled" in console,
             "nocpu: the guest init names the cpu controller on the console")
        need("not usable (no cpu controller" in console, "nocpu: the guest init refuses the start for it")
        need(any("no cpu controller" in e.get("reason", "") for e in cause),
             "nocpu: the recorded cause covers it")
    if m in ("exit", "vanish", "freeze", "early", "nocpu"):
        need("stopped by the guest init" in log, f"{m}: the guest init stopped the VM (exit code 122)")
    if m in ("exit", "vanish", "freeze"):
        # The relay ends 10 s (TEST_AFTER) after its ready byte; its first
        # heartbeat, the proc sensor.start, follows the byte at once.
        start = [e for e in ev if e["kind"] == "sensor.start" and e.get("source") == "proc"]
        gone = at(log, "VM exited for sandbox")
        lat = None
        if start and gone:
            t0 = datetime.datetime.fromisoformat(start[0]["ts"].replace("Z", "+00:00"))
            lat = round((gone - t0).total_seconds() - 10.0, 3)
        lo, hi = (2.0, 3.5) if m == "freeze" else (0.0, 1.0)
        need(lat is not None and lo <= lat <= hi,
             f"{m}: VM stopped {lat} s after the relay's end (window {lo}-{hi} s)")
        if m == "freeze":
            need("stalled (no tick" in log, "freeze: init's watchdog stopped the VM")
    if m == "initwait":
        vmend = open(os.path.join(work, "initwait.vmend")).read().strip()
        need(vmend != "none" and 25 <= float(vmend) <= 40,
             f"initwait: with the supervisor frozen, the guest init stopped the VM {vmend} s after its start (30 s deadline)")
        need("stopped by the guest init" in log, "initwait: the thawed supervisor reads exit code 122 as a monitoring failure")
print(f"mode: {mode}")
if fail:
    print(f"{len(fail)} FAILED:"); [print("  " + f) for f in fail]
sys.exit(1 if fail else 0)
PY
echo "PASS: relay failures stop the sandbox ($(ks_mode) mode)"
