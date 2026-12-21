#!/usr/bin/env python3
"""
Prove the activity-monitoring overlay (enable-activity-audit.py) took effect.

  --configs <file|dir> [...]  source configs (or the libkrunfw directory), before `make`
  --built <.config>        the resolved kernel config, after `make`
                           (olddefconfig may re-select an option)

Exits non-zero listing every option that is not as required.
"""

import os
import sys

def load_overlay():
    import importlib.util
    here = os.path.dirname(os.path.abspath(__file__))
    spec = importlib.util.spec_from_file_location("overlay", os.path.join(here, "enable-activity-audit.py"))
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


def problems(path, arch_hint):
    ov = load_overlay()
    on = ov.ON
    off = ov.OFF + (ov.OFF_AARCH64 if "aarch64" in arch_hint else [])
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
        # A built .config carries no arch in its name: read it from the header.
        hint = os.path.basename(path)
        if args[0] == "--built":
            with open(path) as f:
                head = f.read(4096)
            hint = "aarch64" if ("arm64" in head or "aarch64" in head) else "x86_64"
        bad = problems(path, hint)
        print(f"{'FAIL' if bad else 'ok  '} {path}")
        for b in bad:
            print(f"     {b}")
        failed |= bool(bad)
    sys.exit(1 if failed else 0)


if __name__ == "__main__":
    main()
