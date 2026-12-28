#!/usr/bin/env bash
# Live check of guest kernel hardening (activity-monitoring design §6.6.6,
# plan 4) on Linux/KVM: the sysctls the runtime puts on the kernel command
# line must be in force inside the guest, must not leak into the workload's
# environment, and must not break a Node.js agent workload (libuv can use
# io_uring, which is now disabled).
#
# Usage: hardening-e2e.sh <nanosb binary>
set -euo pipefail
BIN="${1:?usage: hardening-e2e.sh <nanosb binary>}"
NAME="harden-$$"
HOME_DIR="${NANOSB_HOME:-$HOME/.nanosandbox}"

cleanup() { "$BIN" rm -f "$NAME" >/dev/null 2>&1 || true; "$BIN" rm -f "$NAME-node" >/dev/null 2>&1 || true; }
trap cleanup EXIT
cleanup

"$BIN" run --name "$NAME" --exec --detach --timeout 200 docker.io/library/alpine:latest sleep 180
for _ in $(seq 1 60); do grep -q '"exec_ready": *true' "$HOME_DIR/sandboxes/$NAME/state.json" 2>/dev/null && break; sleep 1; done
grep -q '"exec_ready": *true' "$HOME_DIR/sandboxes/$NAME/state.json" || { echo "FAIL: exec channel never ready"; exit 1; }

"$BIN" exec "$NAME" --shell -- '
for k in kernel/unprivileged_bpf_disabled kernel/perf_event_paranoid vm/unprivileged_userfaultfd \
         kernel/dmesg_restrict kernel/kptr_restrict kernel/io_uring_disabled; do
  printf "%s=%s\n" "$k" "$(cat /proc/sys/$k 2>/dev/null || echo missing)"
done
printf "env_sysctl=%s\n" "$(env | grep -c "^sysctl\." || true)"
printf "kcore=%s\n" "$([ -e /proc/kcore ] && echo present || echo absent)"
printf "devmem=%s\n" "$([ -e /dev/mem ] && echo present || echo absent)"
printf "devport=%s\n" "$([ -e /dev/port ] && echo present || echo absent)"
printf "sysrq=%s\n" "$([ -e /proc/sysrq-trigger ] && echo present || echo absent)"
printf "debugfs=%s\n" "$(grep -qw debugfs /proc/filesystems && echo present || echo absent)"
printf "audit=%s\n" "$([ -e /proc/self/loginuid ] && echo present || echo absent)"
printf "modules=%s\n" "$([ -e /proc/modules ] && echo present || echo absent)"
printf "kprobes=%s\n" "$([ -e /sys/bus/event_source/devices/kprobe ] && echo present || echo absent)"
printf "btf=%s\n" "$([ -e /sys/kernel/btf/vmlinux ] && echo present || echo absent)"
[ -e /sys/kernel/security/lsm ] || mount -t securityfs securityfs /sys/kernel/security 2>/dev/null || true
printf "lsm=%s\n" "$(cat /sys/kernel/security/lsm 2>/dev/null || echo missing)"
printf "init_env_sysctl=%s\n" "$(tr "\0" "\n" < /proc/1/environ 2>/dev/null | grep -c "^sysctl\." || true)"
' > /tmp/harden.txt
cat /tmp/harden.txt

# A Node.js workload: file I/O, a child process and a worker thread.
NODE_JS='const fs=require("fs"),cp=require("child_process"),{Worker}=require("worker_threads");
fs.writeFileSync("/tmp/x","y".repeat(1<<20));
const ok=fs.readFileSync("/tmp/x","utf8").length===(1<<20)&&cp.execSync("echo hi").toString().trim()==="hi";
new Worker("require(\"worker_threads\").parentPort.postMessage(1)",{eval:true}).on("message",()=>console.log(ok?"node-ok":"node-bad"));'
B64=$(printf '%s' "$NODE_JS" | base64 | tr -d '\n')
"$BIN" run --name "$NAME-node" --timeout 120 -e "S=$B64" -f docker.io/library/node:22-alpine \
  /bin/sh -c 'echo $S|base64 -d > /tmp/t.js && node /tmp/t.js' > /tmp/harden-node.txt 2>&1 || true
tail -5 /tmp/harden-node.txt

python3 - <<'PY'
import sys
vals = dict(l.strip().split("=", 1) for l in open("/tmp/harden.txt") if "=" in l)
fail = []
def need(c, what):
    print(("ok   " if c else "FAIL ") + what)
    if not c: fail.append(what)
for k, want in [("kernel/unprivileged_bpf_disabled", {"1", "2"}),
                ("kernel/perf_event_paranoid", {"3"}),
                ("vm/unprivileged_userfaultfd", {"0"}),
                ("kernel/dmesg_restrict", {"1"}),
                ("kernel/kptr_restrict", {"2"}),
                ("kernel/io_uring_disabled", {"2"})]:
    need(vals.get(k) in want, f"{k} = {vals.get(k)} (want {'/'.join(sorted(want))})")
need(vals.get("env_sysctl") == "0", "no sysctl.* variable in the workload environment")
# Kernel overlay (enable-activity-ebpf.py), applied to this CI kernel.
for k in ["kcore", "devmem", "devport", "sysrq", "debugfs", "modules", "kprobes"]:
    need(vals.get(k) == "absent", f"{k} is compiled out ({vals.get(k)})")
need(vals.get("audit") == "absent", "audit subsystem is compiled out (eBPF replaces it)")
need(vals.get("btf") == "present", "kernel BTF is exposed (/sys/kernel/btf/vmlinux)")
need("bpf" in vals.get("lsm", "").split(","), f"BPF LSM is active ({vals.get('lsm')})")
need(vals.get("init_env_sysctl") == "0", "no sysctl.* variable in init's environment")
need("node-ok" in open("/tmp/harden-node.txt").read(), "Node.js workload works with io_uring disabled")
sys.exit(1 if fail else 0)
PY
echo "PASS: guest kernel hardening on Linux/KVM"
