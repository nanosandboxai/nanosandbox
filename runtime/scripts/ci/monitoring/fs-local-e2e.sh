#!/usr/bin/env bash
# Guest-local file changes seen by the eBPF kernel sensor (design
# 2026-12-21 §4.2; rulings R7, R11, R12, R14 of the plan), as guest root:
#   R11 failed modifying calls are recorded unless proven outside every
#       watched directory: a non-root write to /etc/passwd, a write and an
#       unlink through a symlink into a read-only bind of /etc (EROFS), a
#       write blocked by the sticky /tmp (protected_regular), a write to a
#       missing directory inside a chroot under /tmp; a successful write
#       outside the watched directories is not recorded.
#   R12/R14 file systems that end up as a root after pivot_root are decided
#       in the view before the pivot: a tmpfs mounted in /tmp, one moved
#       there (mount --move), one bound there (--bind), a submount of an
#       rbind, a subtree bind, a tree attached with open_tree + move_mount,
#       a container-like tmpfs under /run; a write into a detached tree
#       (umount -l) or an anonymous open_tree clone is recorded (undecided);
#       a write to a tmpfs outside the watched directories is not.
# Runs in the rootfs mode of NANOSB_OCI_ROOTFS.
#
# Usage: fs-local-e2e.sh <nanosb binary>
set -euo pipefail
BIN="${1:?usage: fs-local-e2e.sh <nanosb binary>}"
HERE="$(cd "$(dirname "$0")" && pwd)"
. "$HERE/lib-ksensor.sh"
NAME="fslocal-$$"
HOME_DIR="${NANOSB_HOME:-$HOME/.nanosandbox}"
WORK="$(mktemp -d)"
cleanup() { "$BIN" rm -f "$NAME" >/dev/null 2>&1 || true; rm -rf "$WORK"; }
trap cleanup EXIT

CHECKS="$(ks_build_checks "$WORK")"
"$BIN" run --name "$NAME" --exec --detach --run-as-root --timeout 300 docker.io/library/alpine:latest sleep 280 >/dev/null
ks_wait_exec "$BIN" "$NAME"
cp "$CHECKS" "$HOME_DIR/sandboxes/$NAME/agent/ksensor-checks"

# Each case prints "case <name> rc=<exit>"; a pivot runs in its own mount
# namespace and writes /<marker> into the new root.
cat > "$WORK/cases.sh" <<'SH'
set -u
pivot() {  # <new root> <marker>
  unshare -m sh -c "mount --make-rprivate / && cd '$1' && mkdir -p old && pivot_root . old && echo z > '/$2'"
  echo "case $2 rc=$?"
}
tmpfs() { mkdir -p "$1" && mount -t tmpfs t "$1"; }
# R11
echo x > /tmp/r11-setup
su nobody -s /bin/sh -c 'echo x >> /etc/passwd' 2>/dev/null; echo "case r11_passwd rc=$?"
mkdir -p /mnt/roetc && mount -o bind /etc /mnt/roetc && mount -o remount,ro,bind /mnt/roetc && ln -sfn /mnt/roetc /home/roe
(echo x > /home/roe/hostname) 2>/dev/null; echo "case r11_rofs_write rc=$?"
rm /home/roe/hosts 2>/dev/null; echo "case r11_rofs_unlink rc=$?"
echo 2 > /proc/sys/fs/protected_regular
echo x > /tmp/rootfile && chown 1 /tmp/rootfile && chmod 666 /tmp/rootfile
su nobody -s /bin/sh -c 'echo x >> /tmp/rootfile' 2>/dev/null; echo "case r11_sticky rc=$?"
mkdir -p /tmp/jail/bin /tmp/jail/lib && cp /bin/busybox /tmp/jail/bin/ && cp -a /lib/ld-musl* /lib/libc.musl* /tmp/jail/lib/ 2>/dev/null
chroot /tmp/jail /bin/busybox sh -c 'echo x > /nodir/f' 2>/dev/null; echo "case r11_chroot rc=$?"
echo x > /home/okfile; echo "case ctl_home rc=$?"
# R12 / R14
tmpfs /tmp/jail2 && pivot /tmp/jail2 p_tmpfs
# A move needs a private parent mount (directory mode's / is shared).
mkdir -p /mnt/m1 /tmp/jail3
unshare -m sh -c "mount --make-rprivate / && mount -t tmpfs t /mnt/m1 && mount --move /mnt/m1 /tmp/jail3 && cd /tmp/jail3 && mkdir -p old && pivot_root . old && echo z > /p_move"
echo "case p_move rc=$?"
tmpfs /mnt/m2 && mkdir -p /tmp/jail4 && mount -o bind /mnt/m2 /tmp/jail4 && pivot /tmp/jail4 p_bind
tmpfs /mnt/a && tmpfs /mnt/a/sub && mkdir -p /tmp/b && mount -o rbind /mnt/a /tmp/b && pivot /tmp/b/sub p_rbind
tmpfs /mnt/st && mkdir -p /mnt/st/d /tmp/std && mount -o bind /mnt/st/d /tmp/std && pivot /tmp/std p_subtree
tmpfs /mnt/ot && tmpfs /mnt/ot/sub && mkdir -p /tmp/otd && /agent/ksensor-checks move-tree /mnt/ot /tmp/otd >/dev/null && pivot /tmp/otd/sub p_otree
tmpfs /run/ctr/1 && pivot /run/ctr/1 p_run
/agent/ksensor-checks anon-write /mnt/ot p_anon >/dev/null; echo "case p_anon rc=$?"
tmpfs /mnt/lz && (cd /mnt/lz && umount -l /mnt/lz && echo z > p_lazy); echo "case p_lazy rc=$?"
tmpfs /mnt/ctl && echo z > /mnt/ctl/p_ctl; echo "case ctl_tmpfs rc=$?"
SH
"$BIN" exec "$NAME" --shell -- "$(cat "$WORK/cases.sh")" > "$WORK/cases.txt" 2>&1 || true
cat "$WORK/cases.txt"
sleep 2
ks_stop "$BIN" "$NAME"
"$BIN" activity verify "$NAME"
"$BIN" activity show "$NAME" --json > "$WORK/events.jsonl"

python3 - "$WORK/cases.txt" "$WORK/events.jsonl" "$(ks_mode)" <<'PY'
import json, re, sys
cases_txt, events, mode = sys.argv[1:4]
rc = dict(re.findall(r"case (\S+) rc=(\d+)", open(cases_txt).read()))
ev = [json.loads(l) for l in open(events) if l.strip()]
fw = [e for e in ev if e["kind"].startswith("fs.local.")]
fail = []
def need(c, what):
    print(("PASS " if c else "FAIL ") + what)
    if not c: fail.append(what)
# The legacy calls are what busybox uses on x86_64 (open, unlink); aarch64
# has only the *at forms.
SAME = {"openat": {"openat", "open"}, "unlinkat": {"unlinkat", "unlink"}}
def hits(suffix, success=None, op=None):
    return [e for e in fw if any(str(p).endswith(suffix) for p in e.get("paths", []))
            and (success is None or e.get("success") is success)
            and (op is None or e.get("op") in SAME.get(op, {op}))]
def failed(op_kinds):
    return [e for e in fw if e.get("success") is False and e["kind"] in op_kinds]
# R11
need(rc.get("r11_passwd") not in (None, "0") and bool(hits("/etc/passwd", False)),
     f"R11: non-root write to /etc/passwd fails (rc {rc.get('r11_passwd')}) and is recorded")
need(rc.get("r11_rofs_write") not in (None, "0") and bool(hits("/home/roe/hostname", False, "openat")),
     f"R11: write through a symlink into a read-only bind fails (rc {rc.get('r11_rofs_write')}) and is recorded")
need(rc.get("r11_rofs_unlink") not in (None, "0") and bool(hits("/home/roe/hosts", False, "unlinkat")),
     f"R11: unlink there fails (rc {rc.get('r11_rofs_unlink')}) and is recorded")
need(rc.get("r11_sticky") not in (None, "0") and bool(hits("/tmp/rootfile", False)),
     f"R11: write refused by the sticky /tmp fails (rc {rc.get('r11_sticky')}) and is recorded")
need(rc.get("r11_chroot") == "1" and bool(hits("/nodir/f", False)),
     f"R11: write to a missing directory in a chroot under /tmp fails (rc {rc.get('r11_chroot')}) and is recorded")
need(rc.get("ctl_home") == "0" and not hits("/home/okfile"), "control: a successful write under /home is not recorded")
# R12 / R14
for marker, what in [("p_tmpfs", "tmpfs in /tmp"), ("p_move", "tmpfs moved into /tmp (mount --move)"),
                     ("p_bind", "tmpfs bound into /tmp (--bind)"), ("p_rbind", "submount of an rbind into /tmp"),
                     ("p_subtree", "subtree bind into /tmp"), ("p_otree", "tree attached with open_tree + move_mount"),
                     ("p_run", "container-like tmpfs under /run")]:
    need(rc.get(marker) == "0" and bool(hits(marker, True)),
         f"R12/R14: write after pivot_root into a {what} is recorded (rc {rc.get(marker)}; {[e.get('paths') for e in hits(marker)]})")
for marker, what in [("p_anon", "an anonymous open_tree clone"), ("p_lazy", "a detached tree (umount -l)")]:
    need(rc.get(marker) == "0" and bool(hits(marker, True)), f"R14: write into {what} is recorded as undecided (rc {rc.get(marker)})")
need(rc.get("ctl_tmpfs") == "0" and not hits("p_ctl"), "control: a write to a tmpfs outside the watched directories is not recorded")
lost = [e for e in ev if e["kind"] == "sensor.lost" and e.get("source") == "proc"]
need(not lost, f"no proc records lost ({[(e.get('reason'), e.get('count')) for e in lost]})")
print(f"mode: {mode}")
if fail:
    for e in fw:
        if e.get("success") is False or any(m in str(e.get("paths")) for m in ("p_", "roe", "nodir", "rootfile", "passwd")):
            print("  ", e["kind"], e.get("op"), e.get("success"), e.get("paths"), e.get("truncated"), e.get("exe"))
    print(f"{len(fail)} FAILED:"); [print("  " + f) for f in fail]
sys.exit(1 if fail else 0)
PY
echo "PASS: guest-local file changes ($(ks_mode) mode)"
