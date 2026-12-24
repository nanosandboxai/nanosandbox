#!/usr/bin/env python3
"""
Tests for the eBPF kernel-sensor firmware overlay (enable-activity-ebpf.py)
and its check (check-activity-ebpf-config.py), design 2026-12-21 §4.5.

Run from the repository root:
  python3 -m unittest discover -s runtime/scripts/ci -p 'test_activity_ebpf.py'

Needs the libkrunfw submodule (runtime/deps/libkrunfw) for its five configs.
"""

import importlib.util
import os
import shutil
import subprocess
import sys
import tempfile
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
LIBKRUNFW = os.path.normpath(os.path.join(HERE, "..", "..", "deps", "libkrunfw"))
ENABLE = os.path.join(HERE, "enable-activity-ebpf.py")
CHECK = os.path.join(HERE, "check-activity-ebpf-config.py")


def load(path, name):
    spec = importlib.util.spec_from_file_location(name, path)
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


def check(mode, *paths):
    r = subprocess.run(
        [sys.executable, CHECK, mode, *paths], capture_output=True, text=True
    )
    return r.returncode, r.stdout + r.stderr


def replace_line(path, opt, new):
    """Replace the line that sets `opt` (either form) with `new` ('' drops it)."""
    with open(path) as f:
        lines = f.readlines()
    out = []
    for line in lines:
        s = line.strip()
        if s == f"# {opt} is not set" or s.startswith(f"{opt}="):
            if new:
                out.append(new + "\n")
        else:
            out.append(line)
    with open(path, "w") as f:
        f.writelines(out)


HAVE_CONFIGS = os.path.exists(os.path.join(LIBKRUNFW, "config-libkrunfw_aarch64"))


class OverlayTest(unittest.TestCase):
    def setUp(self):
        # Without the submodule the tests fail, so CI cannot pass by skipping
        # them; skipping needs an explicit opt-in.
        if not HAVE_CONFIGS:
            if os.environ.get("NANOSB_ALLOW_NO_SUBMODULE") == "1":
                self.skipTest("libkrunfw submodule not checked out")
            self.fail(f"libkrunfw configs missing under {LIBKRUNFW}: git submodule update --init runtime/deps/libkrunfw")
        self.ov = load(ENABLE, "ebpf_overlay")
        self.tmp = tempfile.mkdtemp()
        for c in self.ov.CONFIGS:
            shutil.copy(os.path.join(LIBKRUNFW, c), os.path.join(self.tmp, c))

    def tearDown(self):
        shutil.rmtree(self.tmp)

    def path(self, name):
        return os.path.join(self.tmp, name)

    def overlay_all(self):
        for c in self.ov.CONFIGS:
            self.ov.apply_config(self.path(c))

    def test_five_configs_overlay_then_check_passes(self):
        self.assertEqual(len(self.ov.CONFIGS), 5)
        self.overlay_all()
        rc, out = check("--configs", self.tmp)
        self.assertEqual(rc, 0, out)
        self.assertEqual(out.count("ok  "), 5, out)

    def test_overlay_is_idempotent(self):
        self.overlay_all()
        for c in self.ov.CONFIGS:
            changed, absent = self.ov.apply_config(self.path(c))
            self.assertEqual((changed, absent), (0, []), c)

    def test_lsm_list_gains_bpf_once(self):
        self.overlay_all()
        for c in self.ov.CONFIGS:
            with open(self.path(c)) as f:
                lsm = [l for l in f if l.startswith("CONFIG_LSM=")]
            self.assertEqual(len(lsm), 1, c)
            self.assertEqual(lsm[0].strip().strip('"').split('"')[1].split(",").count("bpf"), 1, c)

    def test_audit_is_turned_off(self):
        self.overlay_all()
        with open(self.path("config-libkrunfw_x86_64")) as f:
            text = f.read()
        self.assertIn("# CONFIG_AUDIT is not set", text)
        self.assertIn("# CONFIG_AUDITSYSCALL is not set", text)

    def test_config_missing_bpf_lsm_fails_naming_it(self):
        self.overlay_all()
        p = self.path("config-libkrunfw_aarch64")
        replace_line(p, "CONFIG_BPF_LSM", "")
        rc, out = check("--configs", p)
        self.assertEqual(rc, 1, out)
        self.assertIn("CONFIG_BPF_LSM", out)

    def test_lsm_without_bpf_fails(self):
        self.overlay_all()
        p = self.path("config-libkrunfw_x86_64")
        replace_line(p, "CONFIG_LSM", 'CONFIG_LSM="lockdown,yama"')
        rc, out = check("--configs", p)
        self.assertEqual(rc, 1, out)
        self.assertIn("CONFIG_LSM", out)

    def test_kept_off_option_turned_on_fails(self):
        self.overlay_all()
        p = self.path("config-libkrunfw_aarch64")
        replace_line(p, "CONFIG_KPROBES", "CONFIG_KPROBES=y")
        replace_line(p, "CONFIG_COMPAT", "CONFIG_COMPAT=y")
        rc, out = check("--configs", p)
        self.assertEqual(rc, 1, out)
        self.assertIn("CONFIG_KPROBES", out)
        self.assertIn("CONFIG_COMPAT", out)

    def test_kexec_file_on_fails_and_the_overlay_turns_it_off(self):
        # SEV and TDX ship CONFIG_KEXEC_FILE=y upstream.
        for c in ("config-libkrunfw-sev_x86_64", "config-libkrunfw-tdx_x86_64"):
            p = self.path(c)
            replace_line(p, "CONFIG_KEXEC_FILE", "CONFIG_KEXEC_FILE=y")
            rc, out = check("--configs", p)
            self.assertEqual(rc, 1, out)
            self.assertIn("CONFIG_KEXEC_FILE", out)
            self.ov.apply_config(p)
            with open(p) as f:
                self.assertIn("# CONFIG_KEXEC_FILE is not set", f.read())
            rc, out = check("--configs", p)
            self.assertEqual(rc, 0, out)

    def test_built_config_with_kexec_file_fails(self):
        self.overlay_all()
        built = self.path("built.config")
        with open(self.path("config-libkrunfw-tdx_x86_64")) as f:
            body = f.read()
        with open(built, "w") as f:
            f.write("# Linux/x86_64 6.12.76 Kernel Configuration\n")
            f.write(body)
        rc, out = check("--built", built)
        self.assertEqual(rc, 0, out)
        replace_line(built, "CONFIG_KEXEC_FILE", "CONFIG_KEXEC_FILE=y")
        rc, out = check("--built", built)
        self.assertEqual(rc, 1, out)
        self.assertIn("CONFIG_KEXEC_FILE", out)

    def test_built_config_where_olddefconfig_dropped_bpf_lsm_fails_naming_both(self):
        self.overlay_all()
        built = self.path("built.config")
        with open(self.path("config-libkrunfw_aarch64")) as f:
            body = f.read()
        with open(built, "w") as f:
            f.write("#\n# Automatically generated file; DO NOT EDIT.\n")
            f.write("# Linux/arm64 6.12.76 Kernel Configuration\n#\n")
            f.write(body)
        # No uprobe events -> no BPF_EVENTS -> olddefconfig drops BPF_LSM.
        replace_line(built, "CONFIG_BPF_EVENTS", "# CONFIG_BPF_EVENTS is not set")
        replace_line(built, "CONFIG_BPF_LSM", "")
        rc, out = check("--built", built)
        self.assertEqual(rc, 1, out)
        self.assertIn("CONFIG_BPF_LSM", out)
        self.assertIn("CONFIG_BPF_EVENTS", out)

    def test_built_arm64_config_needs_call_ops(self):
        self.overlay_all()
        built = self.path("built.config")
        with open(self.path("config-libkrunfw_aarch64")) as f:
            body = f.read()
        with open(built, "w") as f:
            f.write("# Linux/arm64 6.12.76 Kernel Configuration\n")
            f.write(body)
        rc, out = check("--built", built)
        self.assertEqual(rc, 0, out)
        replace_line(built, "CONFIG_DYNAMIC_FTRACE_WITH_CALL_OPS", "")
        rc, out = check("--built", built)
        self.assertEqual(rc, 1, out)
        self.assertIn("CONFIG_DYNAMIC_FTRACE_WITH_CALL_OPS", out)

    def test_path_and_socket_lsm_hooks_are_turned_on(self):
        # The sensor's file hooks (path_*) need SECURITY_PATH and its
        # socket hooks (socket_*) SECURITY_NETWORK; without them the kernel
        # has no bpf_lsm_path_* / bpf_lsm_socket_* attach points.
        self.overlay_all()
        for c in self.ov.CONFIGS:
            with open(self.path(c)) as f:
                text = f.read()
            self.assertIn("CONFIG_SECURITY_PATH=y\n", text, c)
            self.assertIn("CONFIG_SECURITY_NETWORK=y\n", text, c)
        built = self.path("built.config")
        with open(self.path("config-libkrunfw_aarch64")) as f:
            body = f.read()
        with open(built, "w") as f:
            f.write("# Linux/arm64 6.12.76 Kernel Configuration\n")
            f.write(body)
        replace_line(built, "CONFIG_SECURITY_PATH", "# CONFIG_SECURITY_PATH is not set")
        replace_line(built, "CONFIG_SECURITY_NETWORK", "# CONFIG_SECURITY_NETWORK is not set")
        rc, out = check("--built", built)
        self.assertEqual(rc, 1, out)
        self.assertIn("CONFIG_SECURITY_PATH", out)
        self.assertIn("CONFIG_SECURITY_NETWORK", out)

    def test_rt_group_sched_is_turned_off_and_checked(self):
        # x86_64 ships CONFIG_RT_GROUP_SCHED=y upstream. With it the relay's
        # SCHED_FIFO tick thread and the cgroup v2 cpu controller exclude
        # each other (design §4.4), so the overlay turns it off everywhere.
        p = self.path("config-libkrunfw_x86_64")
        replace_line(p, "CONFIG_RT_GROUP_SCHED", "CONFIG_RT_GROUP_SCHED=y")
        rc, out = check("--configs", p)
        self.assertEqual(rc, 1, out)
        self.assertIn("CONFIG_RT_GROUP_SCHED must be off", out)
        self.overlay_all()
        for c in self.ov.CONFIGS:
            with open(self.path(c)) as f:
                text = f.read()
            self.assertIn("# CONFIG_RT_GROUP_SCHED is not set\n", text, c)
            self.assertNotIn("CONFIG_RT_GROUP_SCHED=", text, c)
        rc, out = check("--configs", self.tmp)
        self.assertEqual(rc, 0, out)
        # A built kernel that still has it (an overlay that did not run).
        built = self.path("built.config")
        with open(p) as f:
            body = f.read()
        with open(built, "w") as f:
            f.write("# Linux/x86 6.12.76 Kernel Configuration\n")
            f.write(body)
        rc, out = check("--built", built)
        self.assertEqual(rc, 0, out)
        replace_line(built, "CONFIG_RT_GROUP_SCHED", "CONFIG_RT_GROUP_SCHED=y")
        rc, out = check("--built", built)
        self.assertEqual(rc, 1, out)
        self.assertIn("CONFIG_RT_GROUP_SCHED", out)

    def test_marker_carries_the_overlay_revision(self):
        # write-netfilter-marker.sh: the eBPF marker (any name ending in
        # activity-ebpf) gets the overlay revision; the netfilter one does not.
        writer = os.path.join(HERE, "write-netfilter-marker.sh")
        built = self.path("built.config")
        with open(built, "w") as f:
            f.write("#\n# Linux/x86 6.12.76 Kernel Configuration\n#\n")
        rev = self.ov.OVERLAY_REVISION
        self.assertGreaterEqual(rev, 2)
        r = subprocess.run([sys.executable, ENABLE, "--revision"], capture_output=True, text=True)
        self.assertEqual((r.returncode, r.stdout.strip()), (0, str(rev)))
        for name in ("libkrunfw.activity-ebpf", "kernel-x86_64.activity-ebpf"):
            marker = self.path(name)
            subprocess.run(["bash", writer, built, marker], check=True, capture_output=True)
            with open(marker) as f:
                self.assertEqual(f.read(), f"6.12.76\noverlay-revision={rev}\n", name)
        marker = self.path("libkrunfw.docker-netfilter")
        subprocess.run(["bash", writer, built, marker], check=True, capture_output=True)
        with open(marker) as f:
            self.assertEqual(f.read(), "6.12.76\n")


if __name__ == "__main__":
    unittest.main()
