#!/usr/bin/env python3
"""
Prove the eBPF kernel-sensor overlay (enable-activity-ebpf.py) took effect.

  --configs <file|dir> [...]  source configs (or the libkrunfw directory), before `make`
  --built <.config>           the resolved kernel config, after `make`.
                              `olddefconfig` silently drops an option whose
                              Kconfig dependency is missing (BPF_LSM without
                              BPF_EVENTS, DEBUG_INFO_BTF without pahole, ...):
                              this is the check that catches it.

Every ON option must be =y, every OFF option must not be =y/=m (the
kept-off list includes `RT_GROUP_SCHED`, on in x86_64 upstream), and
CONFIG_LSM must list `bpf`. Exits non-zero listing every option that is not
as required.
"""

import os
import sys


def load_overlay():
    import importlib.util
    here = os.path.dirname(os.path.abspath(__file__))
    spec = importlib.util.spec_from_file_location("overlay", os.path.join(here, "enable-activity-ebpf.py"))
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


def problems(path, arch_hint):
    ov = load_overlay()
    on, off = ov.wanted(arch_hint)
    values = {}
    with open(path) as f:
        for line in f:
            s = line.strip()
            if s.startswith("# CONFIG_") and s.endswith(" is not set"):
                values[s[2:-len(" is not set")]] = "n"
            elif s.startswith("CONFIG_") and "=" in s:
                k, v = s.split("=", 1)
                values[k] = v
    bad = [f"{o} must be =y (is {values.get(o, 'absent')})" for o in on if values.get(o) != "y"]
    bad += [f"{o} must be off (is ={values[o]})" for o in off if values.get(o) in ("y", "m")]
    lsm = values.get(ov.LSM_OPTION)
    if lsm is None or ov.LSM_NAME not in lsm.strip('"').split(","):
        bad.append(f"{ov.LSM_OPTION} must list {ov.LSM_NAME} (is {lsm if lsm is not None else 'absent'})")
    return bad


def main():
    args = sys.argv[1:]
    if len(args) < 2 or args[0] not in ("--configs", "--built"):
        print(__doc__, file=sys.stderr)
        sys.exit(2)
    failed = False
    paths = []
    for a in args[1:]:
        # A directory means the libkrunfw checkout: check its known configs.
        if os.path.isdir(a):
            ov = load_overlay()
            paths += [os.path.join(a, c) for c in ov.CONFIGS if os.path.exists(os.path.join(a, c))]
        else:
            paths.append(a)
    for path in paths:
        # A built .config carries no arch in its name: read it from the header
        # ("# Linux/arm64 6.12.76 Kernel Configuration").
        hint = os.path.basename(path)
        if args[0] == "--built":
            with open(path) as f:
                head = f.read(4096)
            hint = "aarch64" if ("Linux/arm64" in head or "aarch64" in head) else "other"
        bad = problems(path, hint)
        print(f"{'FAIL' if bad else 'ok  '} {path}")
        for b in bad:
            print(f"     {b}")
        failed |= bool(bad)
    sys.exit(1 if failed else 0)


if __name__ == "__main__":
    main()
