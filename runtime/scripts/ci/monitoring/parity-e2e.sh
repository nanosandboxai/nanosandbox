#!/usr/bin/env bash
# Full parity of the eBPF kernel sensor with the audit sensor it replaced
# (design 2026-12-21 §2, §7 item 0): every syscall of audit rule set v1 is
# made once succeeding and once failing by the static driver
# ksensor-checks/ (`parity`), each call alone in its own child process, and
# the activity log must hold exactly one event for it, with the right `op`,
# `success` and (proc.* events) `exit`.
#
# Outcomes the kernel cannot produce are listed by the driver with the
# reason (syscalls the arch does not have, setfsuid/setfsgid never failing,
# module loading compiled out); every other outcome is driven and checked.
# Runs in the rootfs mode of NANOSB_OCI_ROOTFS (unset: disk, dir: directory).
#
# Usage: parity-e2e.sh <nanosb binary>
set -euo pipefail
BIN="${1:?usage: parity-e2e.sh <nanosb binary>}"
HERE="$(cd "$(dirname "$0")" && pwd)"
. "$HERE/lib-ksensor.sh"
NAME="parity-$$"
HOME_DIR="${NANOSB_HOME:-$HOME/.nanosandbox}"
WORK="$(mktemp -d)"
cleanup() { "$BIN" rm -f "$NAME" >/dev/null 2>&1 || true; rm -rf "$WORK"; }
trap cleanup EXIT

CHECKS="$(ks_build_checks "$WORK")"
"$BIN" run --name "$NAME" --exec --detach --run-as-root --timeout 600 docker.io/library/alpine:latest sleep 580 >/dev/null
ks_wait_exec "$BIN" "$NAME"
cp "$CHECKS" "$HOME_DIR/sandboxes/$NAME/agent/ksensor-checks"
"$BIN" exec "$NAME" -- /agent/ksensor-checks parity /tmp/kparity > "$WORK/calls.txt"
sleep 2
ks_stop "$BIN" "$NAME"
"$BIN" activity verify "$NAME"
"$BIN" activity show "$NAME" --json > "$WORK/events.jsonl"

python3 - "$WORK/calls.txt" "$WORK/events.jsonl" "$(ks_mode)" <<'PY'
import collections, json, sys
calls_txt, events, mode = sys.argv[1:4]
lines = [l.strip().split(None, 4) for l in open(calls_txt) if l.strip()]
ev = [json.loads(l) for l in open(events)]
fail = []
def need(c, what):
    print(("PASS " if c else "FAIL ") + what)
    if not c: fail.append(what)

V1 = """execve execveat connect bind accept accept4 setuid setgid setreuid setregid
setresuid setresgid setfsuid setfsgid capset unshare setns ptrace process_vm_writev
kill tgkill tkill mount umount2 pivot_root chroot bpf perf_event_open memfd_create
io_uring_setup reboot init_module finit_module delete_module open openat openat2
creat truncate ftruncate rename renameat renameat2 unlink unlinkat mkdir mkdirat
rmdir link linkat symlink symlinkat chmod fchmod fchmodat chown fchown lchown
fchownat setxattr lsetxattr fsetxattr""".split()
# The only outcomes allowed to be absent, and why.
import re
KERNEL_CANNOT = re.compile(r"^(no [a-z0-9_]+ syscall on (Aarch64|X86_64)"
                           r"|the kernel never fails it \(it returns the old id\)"
                           r"|loadable modules are compiled out \(CONFIG_MODULES=n\))$")

by = collections.defaultdict(list)
for e in ev:
    if e.get("src") in ("proc", "fs") and "pid" in e and "op" in e:
        by[(e["pid"], e["op"])].append(e)
seen = set()
for l in lines:
    if l[0] == "SKIP":
        _, op, want, why = l[0], l[1], l[2], l[3] + (" " + l[4] if len(l) > 4 else "")
        seen.add((op, want))
        need(bool(KERNEL_CANNOT.match(why)) and (not why.startswith("no ") or why.startswith(f"no {op} ")),
             f"{op} {want}: not driven ({why})")
        continue
    if l[0] != "CALL":
        continue
    _, pid, op, want, ret = l[:5]
    pid, r = int(pid), int(ret)
    seen.add((op, want))
    got = by.get((pid, op), [])
    ok = r >= 0
    detail = [(e["kind"], e.get("success"), e.get("exit"), e.get("paths")) for e in got]
    need(ok == (want == "ok"), f"{op} {want}: driven to that outcome (result {r})")
    good = (len(got) == 1 and got[0].get("success") is ok
            and (not got[0]["kind"].startswith("proc.") or got[0].get("exit") == str(r)))
    need(good, f"{op} {want}: exactly one event, success={ok}, exit={r} ({len(got)} events {detail})")
for op in V1:
    for want in ("ok", "fail"):
        need((op, want) in seen, f"{op} {want}: covered")
print(f"mode: {mode}; {sum(1 for l in lines if l[0] == 'CALL')} calls, "
      f"{sum(1 for l in lines if l[0] == 'SKIP')} outcomes the kernel cannot produce")
if fail:
    print(f"{len(fail)} FAILED:"); [print("  " + f) for f in fail]
sys.exit(1 if fail else 0)
PY
echo "PASS: eBPF sensor parity with audit rule set v1 ($(ks_mode) mode)"
