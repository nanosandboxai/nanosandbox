#!/usr/bin/env bash
# The supervisor fails closed on a broken kernel-sensor relay (design
# 2026-12-21 §4.3, rulings R16/R17, Task 7): test builds of the exec agent
# make the relay fail on cue 10 s after its ready byte (NANOSB_RELAY_TEST,
# compiled in only for these builds), while the workload keeps writing to
# /tmp. Each sandbox must be stopped by the supervisor (state error, exit
# code 1) with the cause recorded first, and its log chain intact:
#   error        an Error frame          -> sensor.dead (relay error)
#   exit         the relay exits         -> sensor.gap or sensor.dead
#   hang         no more frames          -> sensor.gap (heartbeat)
#   noheartbeat  records, no heartbeats  -> sensor.gap (heartbeat)
#   nohello      dials the host too late -> coverage.missing (no relay)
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
MODES="error exit hang noheartbeat nohello"
WORK="$(mktemp -d)"
cleanup() { for m in $MODES; do "$BIN" rm -f "relayfail-$m-$$" >/dev/null 2>&1 || true; done; rm -rf "$WORK"; }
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
for m in $MODES; do
  mkdir -p "$WORK/bin-$m"
  cp "$AGENTS/exec-agent.$m" "$WORK/bin-$m/exec-agent"
  NANOSB_GUEST_BIN_DIR="$WORK/bin-$m" "$BIN" run --name "relayfail-$m-$$" --exec --detach --memory 1024 --timeout 300 \
    docker.io/library/alpine:latest /bin/sh -c 'while :; do echo x > /tmp/loop; sleep 0.3; done' > "$WORK/$m.run" 2>&1 || true
done
for m in $MODES; do
  st="$HOME_DIR/sandboxes/relayfail-$m-$$/state.json"
  for _ in $(seq 1 90); do
    grep -q '"state": *"\(error\|stopped\)"' "$st" 2>/dev/null && break; sleep 1
  done
  cp "$st" "$WORK/$m.state" 2>/dev/null || echo '{}' > "$WORK/$m.state"
  sed 's/\x1b\[[0-9;]*m//g' "$HOME_DIR/sandboxes/relayfail-$m-$$/logs/supervisor.log" > "$WORK/$m.log" 2>/dev/null || true
  "$BIN" activity show "relayfail-$m-$$" --json > "$WORK/$m.jsonl" 2>/dev/null || : > "$WORK/$m.jsonl"
  if "$BIN" activity verify "relayfail-$m-$$" >/dev/null 2>&1; then echo ok > "$WORK/$m.verify"; else echo bad > "$WORK/$m.verify"; fi
done

python3 - "$WORK" "$MODES" "$(ks_mode)" <<'PY'
import json, os, sys
work, modes, mode = sys.argv[1], sys.argv[2].split(), sys.argv[3]
fail = []
def need(c, what):
    print(("PASS " if c else "FAIL ") + what)
    if not c: fail.append(what)
want = {"error": ("sensor.dead",), "exit": ("sensor.gap", "sensor.dead"), "hang": ("sensor.gap",),
        "noheartbeat": ("sensor.gap",), "nohello": ("coverage.missing",)}
for m in modes:
    st = json.load(open(os.path.join(work, f"{m}.state")))
    ev = [json.loads(l) for l in open(os.path.join(work, f"{m}.jsonl")) if l.strip()]
    log = open(os.path.join(work, f"{m}.log")).read()
    cause = [e for e in ev if e["kind"] in want[m] and e.get("source") in ("proc", None)]
    need(st.get("state") == "error" and st.get("exit_code") == 1,
         f"{m}: the sandbox is stopped by the supervisor ({st.get('state')}, exit {st.get('exit_code')})")
    need(bool(cause), f"{m}: the cause is recorded ({[(e['kind'], e.get('reason')) for e in cause][:2]})")
    need("monitoring layer 'proc' is on but cannot run" in log, f"{m}: the supervisor names the proc layer")
    need(open(os.path.join(work, f"{m}.verify")).read().strip() == "ok", f"{m}: log chain intact")
    if m != "nohello":
        loops = [e for e in ev if e["kind"] == "fs.local.write" and "/tmp/loop" in e.get("paths", [])]
        need(bool(loops), f"{m}: the workload's writes were recorded until the failure ({len(loops)})")
print(f"mode: {mode}")
if fail:
    print(f"{len(fail)} FAILED:"); [print("  " + f) for f in fail]
sys.exit(1 if fail else 0)
PY
echo "PASS: relay failures stop the sandbox ($(ks_mode) mode)"
