#!/usr/bin/env python3
"""
Activity-monitoring kernel overlay for libkrunfw configs (design §6.6.5,
§6.6.6, §6.7).

Turns ON the Linux audit subsystem (the guest kernel sensor, plan 5) and
turns OFF kernel attack surface a workload could use to blind it:
/dev/mem, /dev/port, /proc/kcore, magic SysRq, debugfs, and on aarch64 the
32-bit COMPAT syscall layer (32-bit syscalls bypass the 64-bit audit tables).

Idempotent, like enable-docker-netfilter.py: "not set" -> "=y" for ON
options, "=y"/"=m" -> "not set" for OFF options, absent options appended.
`olddefconfig` resolves dependencies during the build; prove the result with
`check-activity-audit-config.py --built <.config>`.

Usage:
  python3 enable-activity-audit.py <config-file> [...]
  python3 enable-activity-audit.py --all
"""

import os
import sys

ON = ["CONFIG_AUDIT", "CONFIG_AUDITSYSCALL"]
OFF = [
    "CONFIG_DEVMEM",
    "CONFIG_DEVPORT",
    "CONFIG_PROC_KCORE",
    "CONFIG_MAGIC_SYSRQ",
    "CONFIG_DEBUG_FS",
]
# Only where the architecture has it (aarch64 libkrunfw sets COMPAT=y).
OFF_AARCH64 = ["CONFIG_COMPAT"]

CONFIGS = [
    "config-libkrunfw_aarch64",
    "config-libkrunfw_x86_64",
    "config-libkrunfw_riscv64",
    "config-libkrunfw-sev_x86_64",
    "config-libkrunfw-tdx_x86_64",
]


def wanted(path):
    off = OFF + (OFF_AARCH64 if "aarch64" in os.path.basename(path) else [])
    return ON, off


def apply_config(path):
    on, off = wanted(path)
    with open(path) as f:
        lines = f.readlines()
    seen, changed = set(), 0
    for i, line in enumerate(lines):
        s = line.strip()
        for opt in on + off:
            if s == f"# {opt} is not set" or s.startswith(f"{opt}="):
                seen.add(opt)
                want = f"{opt}=y" if opt in on else f"# {opt} is not set"
                if s != want:
                    lines[i] = want + "\n"
                    changed += 1
                break
    absent = [o for o in on + off if o not in seen]
    if absent:
        lines.append("\n# Activity monitoring: audit on, attack surface off\n")
        for opt in absent:
            lines.append((f"{opt}=y" if opt in on else f"# {opt} is not set") + "\n")
        changed += len(absent)
    with open(path, "w") as f:
        f.writelines(lines)
    return changed, absent


def main():
    args = sys.argv[1:]
    if not args:
        print(f"Usage: {sys.argv[0]} <config-file> [...] | --all", file=sys.stderr)
        sys.exit(1)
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
