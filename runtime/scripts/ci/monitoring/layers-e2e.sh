#!/usr/bin/env bash
# Per-layer monitoring settings (design 2026-12-21 §5, §7 item 6), through
# the SandboxSpec front door (`nanosb supervise --spec`, as the node agent
# and the shim use it; the local sandbox.yml shares the same resolver):
#   - six sandboxes, each with one layer off (net, fs, proc, exec, pty,
#     console), run the same activity: a network fetch, a write to the
#     shared /agent folder, a write under /tmp, console output, an exec and a
#     terminal exec. Each log has no event of the layer that is off (and no
#     sensor.start for it), still has events of every other layer, and its
#     monitor.config (and `nanosb activity status`) shows the layer off.
#     With proc off no relay runs in the guest.
#   - on firmware without the libkrunfw.activity-ebpf marker, a sandbox with
#     the proc layer on is refused at start with the layer named and why; the
#     same sandbox with proc off starts.
#   - on firmware whose marker is from an earlier overlay (no
#     `overlay-revision=` line, as written before revision 2), the same
#     refusal, naming the revision found, the one needed and the rebuild.
#   - old files load: a spec with the deprecated monitor.pty / require and a
#     host policy with the removed floor fields (ignored with a warning;
#     --no-monitor under `enabled: true` runs unmonitored).
# Runs in the rootfs mode of NANOSB_OCI_ROOTFS.
#
# Usage: layers-e2e.sh <nanosb binary>
set -euo pipefail
BIN="${1:?usage: layers-e2e.sh <nanosb binary>}"
HERE="$(cd "$(dirname "$0")" && pwd)"
. "$HERE/lib-ksensor.sh"
HOME_DIR="${NANOSB_HOME:-$HOME/.nanosandbox}"
LAYERS="net fs proc exec pty console"
WORK="$(mktemp -d)"
# Short: unix socket paths under it (exec.sock) must fit in sun_path.
FW_HOME="$(mktemp -d /tmp/nsbfw.XXXXXX)"
names() { for l in $LAYERS; do echo "layers-$l-$$"; done; }
cleanup() {
  for n in $(names); do "$BIN" rm -f "$n" >/dev/null 2>&1 || true; done
  for n in "layers-old-$$" "layers-nomon-$$"; do "$BIN" rm -f "$n" >/dev/null 2>&1 || true; done
  for n in "layers-nofw-$$" "layers-nofwoff-$$" "layers-oldfw-$$"; do NANOSB_HOME="$FW_HOME" "$BIN" rm -f "$n" >/dev/null 2>&1 || true; done
  rm -rf "$WORK" "$FW_HOME"
}
trap cleanup EXIT

spec() {  # <layers json> -> spec on stdout
  cat <<EOF
{
  "image": "docker.io/library/alpine:latest",
  "cpus": 1,
  "memory_mb": 512,
  "timeout_secs": 300,
  "network": {"enabled": true},
  "command": "/bin/sh",
  "command_args": ["-c", "echo layers-console-line; sleep 280"],
  "monitor": {"layers": $1}
}
EOF
}

# Every layer set explicitly (the spec front door leaves pty off unless
# set), the one under test off.
for l in $LAYERS; do
  spec "{$(for x in $LAYERS; do [ "$x" = "$l" ] && v=false || v=true; printf '"%s": %s,' "$x" "$v"; done | sed 's/,$//')}" > "$WORK/$l.json"
  "$BIN" supervise --name "layers-$l-$$" --spec "$WORK/$l.json" >/dev/null
done
for l in $LAYERS; do ks_wait_exec "$BIN" "layers-$l-$$"; done
for l in $LAYERS; do
  n="layers-$l-$$"
  "$BIN" exec "$n" --shell -- 'echo x > /agent/layers-fs; echo x > /tmp/layers-proc; wget -q -T 5 -O /dev/null http://example.com/ || true' >/dev/null 2>&1 || true
  "$BIN" exec "$n" -- /bin/echo layers-exec >/dev/null
  # A terminal session (pty layer) needs a terminal on the client side.
  script -q /dev/null "$BIN" exec -t "$n" -- /bin/echo layers-tty </dev/null >/dev/null 2>&1 ||
    script -q -c "$BIN exec -t $n -- /bin/echo layers-tty" /dev/null </dev/null >/dev/null 2>&1 || true
  relays=$("$BIN" exec "$n" --shell -- 'for f in /proc/[0-9]*/cmdline; do tr "\0" " " < $f 2>/dev/null; echo; done | grep -c "exec-agent[ ]monitor" || true' 2>/dev/null | tail -1)
  echo "$relays" > "$WORK/$l.relays"
done
sleep 2
for l in $LAYERS; do
  n="layers-$l-$$"
  ks_stop "$BIN" "$n"
  "$BIN" activity verify "$n" >/dev/null
  "$BIN" activity show "$n" --json > "$WORK/$l.jsonl"
  "$BIN" activity status "$n" > "$WORK/$l.status"
done

# Firmware without the eBPF marker: a state root whose libs/ holds the same
# firmware without libkrunfw.activity-ebpf (images and binaries shared).
# Only read-only state is shared: the VM's sandbox profile allows writes
# under this state root only, so bundles/ and ext4/ must be its own.
mkdir -p "$FW_HOME/libs"
for b in bin blobs manifests extracted guest-bin lib; do
  [ -e "$HOME_DIR/$b" ] && ln -s "$HOME_DIR/$b" "$FW_HOME/$b"
done
for f in "$HOME_DIR"/libs/*; do
  case "$(basename "$f")" in libkrunfw.activity-ebpf) ;; *) ln -s "$f" "$FW_HOME/libs/" ;; esac
done
set +e
NANOSB_HOME="$FW_HOME" "$BIN" supervise --name "layers-nofw-$$" --spec "$WORK/net.json" > "$WORK/nofw.txt" 2>&1
NOFW_RC=$?
spec '{"proc": false}' > "$WORK/nofwoff.json"
NANOSB_HOME="$FW_HOME" "$BIN" supervise --name "layers-nofwoff-$$" --spec "$WORK/nofwoff.json" > "$WORK/nofwoff.txt" 2>&1
NOFWOFF_RC=$?
set -e
for _ in $(seq 1 60); do
  grep -q '"exec_ready": *true' "$FW_HOME/sandboxes/layers-nofwoff-$$/state.json" 2>/dev/null && break; sleep 1
done
NOFWOFF_READY=$(grep -c '"exec_ready": *true' "$FW_HOME/sandboxes/layers-nofwoff-$$/state.json" 2>/dev/null || true)
for _ in $(seq 1 30); do
  grep -q '"state": *"\(error\|stopped\)"' "$FW_HOME/sandboxes/layers-nofw-$$/state.json" 2>/dev/null && break; sleep 1
done
cat "$FW_HOME/sandboxes/layers-nofw-$$/state.json" >> "$WORK/nofw.txt" 2>/dev/null || true
NOFW_LOG=$(cat "$FW_HOME/sandboxes/layers-nofw-$$/logs/supervisor.log" 2>/dev/null || true)
printf '%s\n' "$NOFW_LOG" >> "$WORK/nofw.txt"

# The same firmware with a marker from an earlier overlay: the kernel version
# only, no overlay revision (what write-netfilter-marker.sh wrote before).
printf '6.12.76\n' > "$FW_HOME/libs/libkrunfw.activity-ebpf"
set +e
NANOSB_HOME="$FW_HOME" "$BIN" supervise --name "layers-oldfw-$$" --spec "$WORK/net.json" > "$WORK/oldfw.txt" 2>&1
OLDFW_RC=$?
set -e
for _ in $(seq 1 30); do
  grep -q '"state": *"\(error\|stopped\)"' "$FW_HOME/sandboxes/layers-oldfw-$$/state.json" 2>/dev/null && break; sleep 1
done
cat "$FW_HOME/sandboxes/layers-oldfw-$$/state.json" >> "$WORK/oldfw.txt" 2>/dev/null || true
cat "$FW_HOME/sandboxes/layers-oldfw-$$/logs/supervisor.log" >> "$WORK/oldfw.txt" 2>/dev/null || true

# Old files keep loading (design §5.3, §7 item 6): a host policy with the
# removed floor fields, and a spec with the deprecated require/pty fields.
# The floors are ignored with a warning: the person launching decides, so
# --no-monitor runs unmonitored even under `enabled: true`.
mkdir -p "$WORK/oldpol"; chmod 700 "$WORK/oldpol"
printf 'enabled: true\npty: true\nrequire: [net, fs, proc]\nmin_max_size_bytes: 16777216\n' > "$WORK/oldpol/policy.yml"
chmod 600 "$WORK/oldpol/policy.yml"
sed 's/"monitor": {"layers": {}}/"monitor": {"pty": false, "require": ["proc"]}/' > "$WORK/old.json" <<EOF
$(spec '{}')
EOF
NANOSB_MONITOR_POLICY="$WORK/oldpol/policy.yml" "$BIN" supervise --name "layers-old-$$" --spec "$WORK/old.json" >/dev/null
ks_wait_exec "$BIN" "layers-old-$$"
ks_stop "$BIN" "layers-old-$$"
"$BIN" activity show "layers-old-$$" --json > "$WORK/old.jsonl"
sed 's/\x1b\[[0-9;]*m//g' "$HOME_DIR/sandboxes/layers-old-$$/logs/supervisor.log" > "$WORK/old.log" 2>/dev/null || true
set +e
NANOSB_MONITOR_POLICY="$WORK/oldpol/policy.yml" "$BIN" run --name "layers-nomon-$$" --exec --detach --no-monitor \
  --timeout 60 docker.io/library/alpine:latest sleep 50 > "$WORK/nomon.txt" 2>&1
NOMON_RC=$?
set -e
NOMON_LOG=$([ -d "$HOME_DIR/sandboxes/layers-nomon-$$/activity" ] && ls "$HOME_DIR/sandboxes/layers-nomon-$$/activity" | wc -l | tr -d ' ' || echo 0)
"$BIN" rm -f "layers-old-$$" >/dev/null 2>&1 || true
"$BIN" rm -f "layers-nomon-$$" >/dev/null 2>&1 || true

python3 - "$WORK" "$LAYERS" "$NOFW_RC" "$NOFWOFF_RC" "$NOFWOFF_READY" "$(ks_mode)" "$NOMON_RC" "$NOMON_LOG" "$OLDFW_RC" <<'PY'
import json, os, sys
work, layers, nofw_rc, nofwoff_rc, nofwoff_ready, mode, nomon_rc, nomon_log = sys.argv[1:9]
layers = layers.split()
fail = []
def need(c, what):
    print(("PASS " if c else "FAIL ") + what)
    if not c: fail.append(what)
# Which events belong to which layer.
def layer_of(e):
    k = e["kind"]
    if k.startswith("net."): return "net"
    if k.startswith("fs.local.") or k.startswith("proc."): return "proc"
    if k.startswith("fs."): return "fs"
    if k.startswith("exec."): return "exec"
    if k == "pty.chunk":
        return "console" if str(e.get("session", "")).startswith("console") else "pty"
    return None
for off in layers:
    ev = [json.loads(l) for l in open(os.path.join(work, f"{off}.jsonl"))]
    cfg = next((e for e in ev if e["kind"] == "monitor.config"), {})
    got = {}
    for e in ev:
        L = layer_of(e)
        if L: got[L] = got.get(L, 0) + 1
    started = {e.get("source") for e in ev if e["kind"] == "sensor.start"}
    need((cfg.get("layers") or {}).get(off) is False and all((cfg.get("layers") or {}).get(l) is True for l in layers if l != off),
         f"{off} off: monitor.config shows {off} off, the rest on ({cfg.get('layers')})")
    status = open(os.path.join(work, f"{off}.status")).read()
    need(f"{off}  off" in status, f"{off} off: `nanosb activity status` shows it off")
    need(got.get(off, 0) == 0, f"{off} off: no {off} events ({got.get(off, 0)})")
    # net, fs, proc and exec announce themselves with sensor.start; the
    # console recorder announces itself as "pty" (the pty layer has none of
    # its own; it records through the exec tap).
    announced = {"net": "net", "fs": "fs", "proc": "proc", "exec": "exec", "console": "pty"}
    if off in announced:
        need(announced[off] not in started,
             f"{off} off: no sensor.start for it ({sorted(x for x in started if x)})")
    for on in layers:
        if on != off:
            need(got.get(on, 0) > 0, f"{off} off: {on} still recorded ({got.get(on, 0)} events)")
    if off == "proc":
        r = open(os.path.join(work, "proc.relays")).read().strip()
        need(r == "0", f"proc off: no relay process in the guest ({r})")
    else:
        r = open(os.path.join(work, f"{off}.relays")).read().strip()
        need(r == "1", f"{off} off: the relay runs ({r})")
nofw = open(os.path.join(work, "nofw.txt")).read()
need(nofw_rc != "0" or "cannot run" in nofw,
     f"firmware without the marker, proc on: start refused (exit {nofw_rc})")
need("monitoring layer 'proc' is on but cannot run" in nofw and "libkrunfw.activity-ebpf missing" in nofw,
     "firmware without the marker: the refusal names the layer and the missing marker")
oldfw = open(os.path.join(work, "oldfw.txt")).read()
need(sys.argv[9] != "0" or "cannot run" in oldfw,
     f"firmware from an earlier overlay, proc on: start refused (exit {sys.argv[9]})")
need("monitoring layer 'proc' is on but cannot run" in oldfw and "too old" in oldfw
     and "overlay revision 1, this runtime needs" in oldfw and "rebuild the firmware" in oldfw,
     "firmware from an earlier overlay: the refusal names the layer, the revisions and the rebuild")
need("stopped by the guest init" not in oldfw and "exit code 122" not in oldfw,
     "firmware from an earlier overlay: refused at create, not by the guest init at boot")
need(nofwoff_rc == "0" and nofwoff_ready == "1",
     f"firmware without the marker, proc off: the sandbox starts (exit {nofwoff_rc}, exec ready {nofwoff_ready})")
old = [json.loads(l) for l in open(os.path.join(work, "old.jsonl"))]
ocfg = next((e for e in old if e["kind"] == "monitor.config"), {})
ol = ocfg.get("layers") or {}
need(ol.get("pty") is False and all(ol.get(l) is True for l in layers if l != "pty"),
     f"old spec (pty: false, require) and old policy (floors) load: pty off, the rest on ({ol})")
olog = open(os.path.join(work, "old.log")).read()
need("deprecated and ignored" in olog, "the deprecated floor / require fields are logged as ignored")
need(nomon_rc == "0" and nomon_log == "0",
     f"--no-monitor under a policy with `enabled: true` runs unmonitored (exit {nomon_rc}, {nomon_log} log files)")
print(f"mode: {mode}")
if fail:
    print(open(os.path.join(work, "nofw.txt")).read()[-1500:])
    print(f"{len(fail)} FAILED:"); [print("  " + f) for f in fail]
sys.exit(1 if fail else 0)
PY
echo "PASS: per-layer monitoring settings ($(ks_mode) mode)"
