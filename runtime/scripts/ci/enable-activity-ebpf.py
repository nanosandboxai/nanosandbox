#!/usr/bin/env python3
"""
eBPF kernel-sensor overlay for libkrunfw configs (eBPF sensor design
2026-12-21 §4.5; replaces the audit overlay).

Turns ON what the guest kernel sensor needs: the BPF LSM (`SECURITY`,
`BPF_LSM`, `bpf` appended to `CONFIG_LSM`) with the path and socket hooks
(`SECURITY_PATH`, `SECURITY_NETWORK`), the BPF JIT (always on),
tracepoints and BPF events (through uprobe events, because `KPROBES` stays
off), ftrace with direct calls for fentry/fexit, and BTF
(`DEBUG_INFO` + `DEBUG_INFO_BTF`, exposed as /sys/kernel/btf/vmlinux).
Turns OFF audit (no longer the collector) and keeps OFF kernel attack
surface a workload could use to blind the sensor: modules, kexec (both
kexec_load and kexec_file_load), /dev/mem,
/dev/port, /proc/kcore, magic SysRq, debugfs, kprobes, and on aarch64 the
32-bit COMPAT syscall layer. Also keeps OFF `RT_GROUP_SCHED` (on in the
x86_64 config upstream): with it, cgroup v2 enables the `cpu` controller
only while no realtime task sits outside the root cgroup, and a task in a
cpu cgroup cannot become realtime; the relay's SCHED_FIFO tick thread and
the workload's `cpu` controller need both (design §4.4).

Kconfig dependencies the design names are listed too: `DEBUG_KERNEL` (the
debug-info choice depends on it; off on aarch64/riscv64 upstream),
`DEBUG_INFO_NONE` off (the other member of that choice), `SECURITYFS`
(/sys/kernel/security/lsm), `BPF_SYSCALL`.

Idempotent, like enable-docker-netfilter.py: "not set" -> "=y" for ON
options, "=y"/"=m" -> "not set" for OFF options, absent options appended.
`olddefconfig` resolves dependencies during the build and silently drops
an option whose dependency is missing (DEBUG_INFO_BTF without `pahole`, for
example); prove the result with `check-activity-ebpf-config.py --built`.

The firmware's `libkrunfw.activity-ebpf` marker carries OVERLAY_REVISION
(write-netfilter-marker.sh), and the runtime refuses the `proc` layer on a
firmware whose revision is lower than the one it needs
(runtime/crates/runtime/src/firmware.rs, EBPF_OVERLAY_REVISION).

Usage:
  python3 enable-activity-ebpf.py <config-file> [...]
  python3 enable-activity-ebpf.py --all
  python3 enable-activity-ebpf.py --revision
"""

import os
import sys

# The overlay's revision. Raise it, together with EBPF_OVERLAY_REVISION in
# runtime/crates/runtime/src/firmware.rs, whenever the runtime or the guest
# starts to depend on a change of the lists below, so that a firmware built
# from an earlier overlay is told apart from a current one.
#   1  the first eBPF overlay (markers without a revision line)
#   2  RT_GROUP_SCHED off (the relay's realtime tick thread and the cgroup v2
#      cpu controller need both)
OVERLAY_REVISION = 2

ON = [
    "CONFIG_SECURITY",
    "CONFIG_SECURITYFS",
    # The LSM hooks the sensor attaches to: path_* (file changes, chroot)
    # exist only with SECURITY_PATH, socket_* (connect, bind, accept,
    # sendmsg) only with SECURITY_NETWORK.
    "CONFIG_SECURITY_PATH",
    "CONFIG_SECURITY_NETWORK",
    "CONFIG_BPF_SYSCALL",
    "CONFIG_BPF_JIT",
    "CONFIG_BPF_JIT_ALWAYS_ON",
    "CONFIG_BPF_LSM",
    "CONFIG_PERF_EVENTS",
    "CONFIG_FTRACE",
    "CONFIG_UPROBES",
    "CONFIG_UPROBE_EVENTS",
    "CONFIG_BPF_EVENTS",
    "CONFIG_TRACEPOINTS",
    "CONFIG_FUNCTION_TRACER",
    "CONFIG_DYNAMIC_FTRACE",
    "CONFIG_DYNAMIC_FTRACE_WITH_DIRECT_CALLS",
    "CONFIG_DEBUG_KERNEL",
    "CONFIG_DEBUG_INFO",
    "CONFIG_DEBUG_INFO_DWARF_TOOLCHAIN_DEFAULT",
    "CONFIG_DEBUG_INFO_BTF",
    "CONFIG_SYSFS",
]
# arm64 reaches direct calls (fentry/fexit) through call ops.
ON_AARCH64 = ["CONFIG_DYNAMIC_FTRACE_WITH_CALL_OPS"]

OFF = [
    # No longer needed: eBPF replaces audit.
    "CONFIG_AUDIT",
    "CONFIG_AUDITSYSCALL",
    # BTF needs full DWARF; NONE is the other member of the debug-info choice.
    "CONFIG_DEBUG_INFO_REDUCED",
    "CONFIG_DEBUG_INFO_NONE",
    # Kept off: attack surface a workload could use to blind the sensor.
    "CONFIG_MODULES",
    # Every kexec path: kexec_load and kexec_file_load (on in SEV/TDX upstream).
    "CONFIG_KEXEC",
    "CONFIG_KEXEC_FILE",
    "CONFIG_DEVMEM",
    "CONFIG_DEVPORT",
    "CONFIG_PROC_KCORE",
    "CONFIG_MAGIC_SYSRQ",
    "CONFIG_DEBUG_FS",
    "CONFIG_KPROBES",
    # Realtime group scheduling: with it the relay's SCHED_FIFO tick thread
    # (in its own cgroup) and the cgroup v2 `cpu` controller exclude each
    # other (on in the x86_64 config upstream).
    "CONFIG_RT_GROUP_SCHED",
]
# Only where the architecture has it (aarch64 libkrunfw sets COMPAT=y).
OFF_AARCH64 = ["CONFIG_COMPAT"]

# The LSM that must be in the ordered CONFIG_LSM list.
LSM_OPTION = "CONFIG_LSM"
LSM_NAME = "bpf"

CONFIGS = [
    "config-libkrunfw_aarch64",
    "config-libkrunfw_x86_64",
    "config-libkrunfw_riscv64",
    "config-libkrunfw-sev_x86_64",
    "config-libkrunfw-tdx_x86_64",
]


def wanted(arch_hint):
    """The ON and OFF lists for a config whose name (or header) is `arch_hint`."""
    arm = "aarch64" in arch_hint or "arm64" in arch_hint
    on = ON + (ON_AARCH64 if arm else [])
    off = OFF + (OFF_AARCH64 if arm else [])
    return on, off


def lsm_with_bpf(value):
    """`value` (a quoted CONFIG_LSM string) with `bpf` appended once."""
    names = [n for n in value.strip().strip('"').split(",") if n]
    if LSM_NAME not in names:
        names.append(LSM_NAME)
    return '"' + ",".join(names) + '"'


def apply_config(path):
    on, off = wanted(os.path.basename(path))
    with open(path) as f:
        lines = f.readlines()
    seen, changed = set(), 0
    for i, line in enumerate(lines):
        s = line.strip()
        if s.startswith(f"{LSM_OPTION}="):
            seen.add(LSM_OPTION)
            want = f"{LSM_OPTION}={lsm_with_bpf(s.split('=', 1)[1])}"
            if s != want:
                lines[i] = want + "\n"
                changed += 1
            continue
        for opt in on + off:
            if s == f"# {opt} is not set" or s.startswith(f"{opt}="):
                seen.add(opt)
                want = f"{opt}=y" if opt in on else f"# {opt} is not set"
                if s != want:
                    lines[i] = want + "\n"
                    changed += 1
                break
    absent = [o for o in on + off if o not in seen]
    if LSM_OPTION not in seen:
        absent.append(LSM_OPTION)
    if absent:
        lines.append("\n# Activity monitoring: eBPF kernel sensor on, audit and attack surface off\n")
        for opt in absent:
            if opt == LSM_OPTION:
                lines.append(f'{LSM_OPTION}="{LSM_NAME}"\n')
            else:
                lines.append((f"{opt}=y" if opt in on else f"# {opt} is not set") + "\n")
        changed += len(absent)
    with open(path, "w") as f:
        f.writelines(lines)
    return changed, absent


def main():
    args = sys.argv[1:]
    if not args:
        print(f"Usage: {sys.argv[0]} <config-file> [...] | --all | --revision", file=sys.stderr)
        sys.exit(1)
    if args == ["--revision"]:
        print(OVERLAY_REVISION)
        return
    if args == ["--all"]:
        base = os.path.normpath(
            os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "..", "deps", "libkrunfw")
        )
        args = [os.path.join(base, c) for c in CONFIGS]
    failed = []
    for path in args:
        if not os.path.exists(path):
            print(f"  SKIP (missing): {path}", file=sys.stderr)
            failed.append(path)
            continue
        changed, absent = apply_config(path)
        print(f"  {os.path.basename(path)}: {changed} change(s), {len(absent)} appended")
    sys.exit(1 if failed else 0)


if __name__ == "__main__":
    main()
