"""ManagedRuntime: helper lookup, provisioning and lifecycle, for both the
POSIX and the Windows branch (the OS decisions take a ``windows`` flag, so
both branches run on every OS)."""

import functools
import hashlib
import http.server
import io
import os
import shutil
import signal
import subprocess
import sys
import tarfile
import tempfile
import textwrap
import threading
import time
import unittest
import zipfile
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

from nanosandbox import runtime  # noqa: E402

_REPO = Path(__file__).resolve().parents[3]
_SCRIPTS = _REPO / "scripts" / "sdk"
_POWERSHELL = "C:\\Windows\\System32\\WindowsPowerShell\\v1.0\\powershell.exe"


def _read_text(path: Path) -> str:
    # Universal newlines: a Windows checkout may carry CRLF.
    with open(path, encoding="utf-8") as fh:
        return fh.read()


class EmbeddedProvisionerTest(unittest.TestCase):
    def test_embedded_sh_matches_the_script(self) -> None:
        self.assertEqual(runtime._EMBEDDED_PROVISIONER, _read_text(_SCRIPTS / "ensure-runtime.sh"))

    def test_embedded_ps1_matches_the_script(self) -> None:
        self.assertEqual(
            runtime._EMBEDDED_PROVISIONER_PS1, _read_text(_SCRIPTS / "ensure-runtime.ps1")
        )

    def test_embedded_copy_per_os(self) -> None:
        self.assertIs(runtime._embedded_provisioner(True), runtime._EMBEDDED_PROVISIONER_PS1)
        self.assertIs(runtime._embedded_provisioner(False), runtime._EMBEDDED_PROVISIONER)


class _Env(unittest.TestCase):
    """Runs each test with a controlled environment."""

    def setUp(self) -> None:
        self.tmp = os.path.realpath(tempfile.mkdtemp(prefix="nanosb-rt-"))
        keep = {k: v for k, v in os.environ.items() if k not in (
            "NANOSB_RUNTIME_BIN", "NANOSB_HOME", "NANOSB_PROVISIONER", "NANOSB_VERSION"
        )}
        keep["PATH"] = os.path.join(self.tmp, "path")
        os.makedirs(keep["PATH"])
        self._env = mock.patch.dict(os.environ, keep, clear=True)
        self._env.start()
        # The repo's target/debug must not be found by the lookup tests.
        self._repo = mock.patch.object(runtime, "__file__", os.path.join(self.tmp, "a", "b", "c", "runtime.py"))
        self._repo.start()

    def tearDown(self) -> None:
        self._repo.stop()
        self._env.stop()
        shutil.rmtree(self.tmp, ignore_errors=True)

    def touch(self, *parts: str, executable: bool = False) -> str:
        path = os.path.join(self.tmp, *parts)
        os.makedirs(os.path.dirname(path), exist_ok=True)
        with open(path, "wb"):
            pass
        if executable:
            os.chmod(path, 0o755)
        return path


class HelperLookupTest(_Env):
    def test_helper_name(self) -> None:
        self.assertEqual(runtime.runtime_bin_name(True), "nanosb-runtime.exe")
        self.assertEqual(runtime.runtime_bin_name(False), "nanosb-runtime")
        self.assertEqual(
            runtime.runtime_bin_name(), "nanosb-runtime.exe" if os.name == "nt" else "nanosb-runtime"
        )

    def test_home_defaults(self) -> None:
        self.assertEqual(
            runtime.nanosb_home(True, {"USERPROFILE": "C:\\Users\\alice"}),
            "C:\\Users\\alice\\.nanosandbox",
        )
        self.assertEqual(
            runtime.nanosb_home(True, {"USERPROFILE": "C:\\Users\\alice\\", "HOME": "/x"}),
            "C:\\Users\\alice\\.nanosandbox",
        )
        self.assertEqual(runtime.nanosb_home(True, {"NANOSB_HOME": "D:\\nb"}), "D:\\nb")
        self.assertEqual(runtime.nanosb_home(False, {"NANOSB_HOME": "/nb"}), "/nb")
        self.assertEqual(runtime.nanosb_home(False, {}), str(Path.home() / ".nanosandbox"))

    def test_lookup_order(self) -> None:
        for windows, name in ((True, "nanosb-runtime.exe"), (False, "nanosb-runtime")):
            with self.subTest(windows=windows):
                self.assertIsNone(runtime.find_runtime_bin(windows))
                dev = self.touch("target", "debug", name)
                with mock.patch.object(runtime, "__file__", os.path.join(self.tmp, "sdk", "python", "nanosandbox", "runtime.py")):
                    self.assertTrue(os.path.samefile(runtime.find_runtime_bin(windows), dev))
                if windows == (os.name == "nt"):
                    # PATH lookup is the host's own (shutil.which honours
                    # PATHEXT on Windows), so it is checked for the host OS.
                    on_path = self.touch("path", name, executable=True)
                    self.assertTrue(os.path.samefile(runtime.find_runtime_bin(windows), on_path))
                os.environ["NANOSB_HOME"] = os.path.join(self.tmp, "home")
                in_home = self.touch("home", "bin", name)
                self.assertEqual(runtime.find_runtime_bin(windows), in_home)
                explicit = self.touch("explicit", "helper")
                os.environ["NANOSB_RUNTIME_BIN"] = explicit
                self.assertEqual(runtime.find_runtime_bin(windows), explicit)
                for k in ("NANOSB_HOME", "NANOSB_RUNTIME_BIN"):
                    del os.environ[k]
                for d in ("target", "path", "home", "explicit"):
                    shutil.rmtree(os.path.join(self.tmp, d), ignore_errors=True)
                os.makedirs(os.environ["PATH"], exist_ok=True)

    def test_windows_does_not_find_the_posix_name(self) -> None:
        os.environ["NANOSB_HOME"] = os.path.join(self.tmp, "home")
        self.touch("home", "bin", "nanosb-runtime")
        self.assertIsNone(runtime.find_runtime_bin(True))


class ProvisionerTest(_Env):
    def test_command_lines(self) -> None:
        self.assertEqual(
            runtime.provisioner_command("C:\\s\\ensure-runtime.ps1", True, {"SystemRoot": "C:\\Windows"}),
            [_POWERSHELL, "-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-File",
             "C:\\s\\ensure-runtime.ps1"],
        )
        self.assertEqual(
            runtime.provisioner_command("/s/ensure-runtime.sh", False, {}), ["bash", "/s/ensure-runtime.sh"]
        )

    def test_powershell_path(self) -> None:
        self.assertEqual(runtime.windows_powershell({}), _POWERSHELL)
        self.assertEqual(
            runtime.windows_powershell({"SystemRoot": "D:\\WINNT\\"}),
            "D:\\WINNT\\System32\\WindowsPowerShell\\v1.0\\powershell.exe",
        )
        self.assertEqual(
            runtime.windows_powershell({"SYSTEMROOT": "E:\\Win"}),
            "E:\\Win\\System32\\WindowsPowerShell\\v1.0\\powershell.exe",
        )

    def test_finds_the_repo_script_per_os(self) -> None:
        with mock.patch.object(runtime, "__file__", str(_REPO / "sdk" / "python" / "nanosandbox" / "runtime.py")):
            self.assertEqual(runtime._find_provisioner(True), str(_SCRIPTS / "ensure-runtime.ps1"))
            self.assertEqual(runtime._find_provisioner(False), str(_SCRIPTS / "ensure-runtime.sh"))
        os.environ["NANOSB_PROVISIONER"] = self.touch("custom.ps1")
        self.assertEqual(runtime._find_provisioner(True), os.environ["NANOSB_PROVISIONER"])

    def _run(self, windows: bool, script_found: bool):
        seen = {}

        def fake_run(cmd, check, env):
            seen["cmd"] = list(cmd)
            seen["env"] = dict(env)
            seen["check"] = check
            script = cmd[-1]
            seen["script_text"] = _read_text(Path(script))
            return subprocess.CompletedProcess(cmd, 0)

        found = self.touch("found" + (".ps1" if windows else ".sh")) if script_found else None
        with mock.patch.object(runtime, "_find_provisioner", return_value=found), \
                mock.patch.object(runtime.subprocess, "run", side_effect=fake_run):
            runtime._run_provisioner(windows)
        return seen, found

    def test_runs_found_script_with_powershell_on_windows(self) -> None:
        os.environ["SystemRoot"] = "C:\\Windows"
        seen, found = self._run(True, True)
        self.assertEqual(seen["cmd"][:-1], runtime.provisioner_command("x", True)[:-1])
        self.assertEqual(seen["cmd"][0], _POWERSHELL)
        self.assertEqual(seen["cmd"][-1], found)
        self.assertTrue(seen["check"])
        self.assertEqual(seen["env"]["NANOSB_VERSION"], runtime._sdk_version())

    def test_runs_embedded_ps1_on_windows(self) -> None:
        seen, _ = self._run(True, False)
        script = seen["cmd"][-1]
        self.assertTrue(script.endswith(".ps1"))
        self.assertEqual(seen["cmd"][-2], "-File")
        self.assertEqual(seen["script_text"], runtime._EMBEDDED_PROVISIONER_PS1)
        self.assertFalse(os.path.exists(script), "temp provisioner not removed")

    def test_runs_embedded_sh_on_posix(self) -> None:
        seen, _ = self._run(False, False)
        self.assertEqual(seen["cmd"][0], "bash")
        self.assertTrue(seen["cmd"][-1].endswith(".sh"))
        self.assertEqual(seen["script_text"], runtime._EMBEDDED_PROVISIONER)

    def test_user_version_is_not_overridden(self) -> None:
        os.environ["NANOSB_VERSION"] = "9.9.9"
        seen, _ = self._run(True, True)
        self.assertEqual(seen["env"]["NANOSB_VERSION"], "9.9.9")


_FAKE_HELPER = textwrap.dedent(
    """
    import sys, time
    args = sys.argv[1:]
    assert args[0] == "serve" and args[1] == "--socket", args
    open(args[2], "wb").close()
    time.sleep(60)
    """
)


class ManagedRuntimeTest(_Env):
    def test_serve_command(self) -> None:
        self.assertEqual(
            runtime.serve_command("C:\\nb\\nanosb-runtime.exe", "C:\\t\\helper.sock"),
            ["C:\\nb\\nanosb-runtime.exe", "serve", "--socket", "C:\\t\\helper.sock"],
        )

    def test_spawns_waits_for_the_endpoint_and_cleans_up(self) -> None:
        script = os.path.join(self.tmp, "fake_helper.py")
        with open(script, "w", encoding="utf-8") as fh:
            fh.write(_FAKE_HELPER)
        real = runtime.serve_command

        def serve(binary, sock):
            self.assertEqual(real(binary, sock)[1:], ["serve", "--socket", sock])
            return [sys.executable, script, "serve", "--socket", sock]

        with mock.patch.object(runtime, "serve_command", side_effect=serve):
            rt = runtime.ManagedRuntime(binary="nanosb-runtime-under-test", wait_secs=30)
        try:
            self.assertTrue(rt.socket.exists())
            self.assertEqual(rt.socket.name, "helper.sock")
            self.assertIsNone(rt.proc.poll())
        finally:
            rt.close()
        self.assertIsNotNone(rt.proc.poll())
        self.assertFalse(rt.dir.exists())

    def test_helper_exit_before_endpoint_is_an_error(self) -> None:
        with mock.patch.object(
            runtime, "serve_command", return_value=[sys.executable, "-c", "raise SystemExit(3)"]
        ):
            with self.assertRaises(RuntimeError):
                runtime.ManagedRuntime(binary="x", wait_secs=30)


class _Release(unittest.TestCase):
    """The provisioner of this system, and a release on this machine for it."""

    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.tmp = Path(folder.name)
        self.home, self.windows = self.tmp / "home", os.name == "nt"
        self.helper = self.home / "bin" / ("nanosb-runtime.exe" if self.windows else "nanosb-runtime")
        self.served = self.tmp / "release" / "v1.2.3"
        self.served.mkdir(parents=True)
        system = {"nt": "windows-amd64.zip"}.get(os.name)
        if not system:
            arch = {"aarch64": "arm64", "amd64": "x86_64"}.get(os.uname().machine, os.uname().machine)
            system = f"{os.uname().sysname.lower()}-{arch}.tar.gz"
        self.bundle = self.served / f"nanosandbox-runtime-{system}"
        handler = functools.partial(Quiet, directory=str(self.tmp / "release"))
        server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), handler)
        self.addCleanup(server.server_close)
        self.addCleanup(server.shutdown)
        threading.Thread(target=server.serve_forever, daemon=True).start()
        self.env = {**os.environ, "NANOSB_HOME": str(self.home), "NANOSB_VERSION": "1.2.3",
                    "NANOSB_RUNTIME_URL": f"http://127.0.0.1:{server.server_port}"}
        for name in ("NANOSB_OFFLINE", "NANOSB_RUNTIME_SHA256", "NANOSB_VERIFY_COSIGN"):
            self.env.pop(name, None)
        # Random: what is broken in it below is no other valid data.
        self.files = {f"bin/{self.helper.name}": b"#!/bin/sh\nexit 0\n", "bin/krun-init": b"\0\1\2",
                      "libs/large": os.urandom(1 << 20)}
        self.pack(self.files)

    def pack(self, files):
        if self.windows:
            with zipfile.ZipFile(self.bundle, "w", zipfile.ZIP_DEFLATED) as bundle:
                bundle.writestr("bin/", "")
                for name, data in files.items():
                    bundle.writestr(name, data)
        else:
            with tarfile.open(self.bundle, "w:gz") as bundle:
                for name, data in files.items():
                    member = tarfile.TarInfo(name)
                    member.size = len(data)
                    bundle.addfile(member, io.BytesIO(data))

    def publish(self, sha256=None):
        sha256 = sha256 or hashlib.sha256(self.bundle.read_bytes()).hexdigest()
        (self.served / f"{self.bundle.name}.sha256").write_bytes(f"{sha256}  {self.bundle.name}\n".encode())

    def provision(self, sha256=None):
        self.publish(sha256)
        return self.call()

    def call(self):
        script = "ensure-runtime.ps1" if self.windows else "ensure-runtime.sh"
        command = runtime.provisioner_command(str(_SCRIPTS / script), self.windows, os.environ)
        return subprocess.run(command, env=self.env, capture_output=True, text=True, errors="replace")

    def assert_installed(self, said):
        self.assertEqual(said.returncode, 0, said.stderr)
        found = {p.relative_to(self.home).as_posix(): p.read_bytes() for p in self.home.rglob("*") if p.is_file()}
        self.assertEqual(sorted(found), sorted(self.files))
        self.assertTrue(all(found[name] == data for name, data in self.files.items()))


@unittest.skipUnless(os.name == "nt" or shutil.which("curl"), "needs curl")
class InstallTest(_Release):
    def test_it_installs_over_what_is_there(self):
        old = self.home / "bin" / "krun-init"
        old.parent.mkdir(parents=True)
        old.write_bytes(b"old and longer")
        self.assert_installed(self.provision(hashlib.sha256(self.bundle.read_bytes()).hexdigest().upper()))

    def test_the_next_call_repairs_an_unpack_that_failed(self):
        """The helper comes first in the bundle, and what is behind it is broken."""
        whole = self.bundle.read_bytes()
        broken = bytearray(whole)
        at = len(whole) // 2
        broken[at:at + 4096] = b"\xff" * 4096
        self.bundle.write_bytes(broken if self.windows else whole[:at])
        said = self.provision()
        self.assertNotEqual(said.returncode, 0, said.stderr)
        self.assertFalse(self.helper.exists(), "half a runtime counts as installed")
        self.assertEqual([p for p in self.home.rglob("*") if p.is_file()], [])
        self.bundle.write_bytes(whole)
        self.assert_installed(self.provision())

    def test_it_refuses_another_sha256(self):
        said = self.provision("0" * 64)
        self.assertEqual(said.returncode, 1)
        self.assertIn("sha256 mismatch", said.stderr)
        self.assertFalse(self.home.exists())

    def test_a_runtime_that_came_meanwhile_stays(self):
        """Installed and running by the time this call has its own ready: Windows
        does not let go of a program that runs. The bundle has no marker of the
        firmware, and that of the other one stays with its files."""
        marker = self.home / ("bin" if self.windows else "libs") / "libkrunfw.docker-netfilter"
        opened = []

        def other(path):
            if path.endswith(self.bundle.name) and not opened:
                for file, data in ((marker, b"6.12"), (self.helper, b"the other's")):
                    file.parent.mkdir(parents=True, exist_ok=True)
                    file.write_bytes(data)
                    file.chmod(0o755)
                opened.append(open(self.helper, "rb"))
                self.addCleanup(opened[0].close)

        with mock.patch.object(Quiet, "before", staticmethod(other)):
            said = self.provision()
        self.assertEqual(said.returncode, 0, said.stderr)
        self.assertEqual(opened[0].read(), b"the other's")
        found = {p.relative_to(self.home).as_posix(): p.read_bytes() for p in self.home.rglob("*") if p.is_file()}
        self.assertEqual(found, {marker.relative_to(self.home).as_posix(): b"6.12",
                                 self.helper.relative_to(self.home).as_posix(): b"the other's"})

    def test_many_at_once_all_have_it(self):
        self.publish()  # once: a call can read it at any time
        with ThreadPoolExecutor(6) as pool:
            for said in list(pool.map(lambda _: self.call(), range(6))):
                self.assert_installed(said)

    @unittest.skipIf(os.name == "nt", "the lock goes with its process there")
    def test_the_lock_of_a_killed_call_is_taken_over(self):
        """Also when another process has its number by now: nobody holds it for long."""
        for other in (False, True):
            with self.subTest(other=other):
                shutil.rmtree(self.home, ignore_errors=True)
                self.killed_while_it_installs()
                lock = self.home / ".ensure-runtime.lock"
                if other:
                    (held,) = lock.iterdir()
                    held = held.rename(lock / f"{os.getpid()}.x")
                    os.utime(held, (time.time() - 600,) * 2)
                began = time.monotonic()
                self.assert_installed(self.provision())
                self.assertLess(time.monotonic() - began, 10)
                self.assertFalse(lock.exists())

    @unittest.skipIf(os.name == "nt", "the lock goes with its process there")
    def test_a_call_that_waits_ends_when_the_runtime_is_there(self):
        """Not only when the lock is free: a runtime that is there is enough."""
        lock = self.home / ".ensure-runtime.lock"

        def other(path):
            if path.endswith(self.bundle.name):
                lock.mkdir(parents=True)
                (lock / f"{os.getpid()}.x").touch()
                self.helper.parent.mkdir()
                self.helper.write_bytes(b"the other's")
                self.helper.chmod(0o755)

        with mock.patch.object(Quiet, "before", staticmethod(other)):
            began = time.monotonic()
            said = self.provision()
        self.assertEqual(said.returncode, 0, said.stderr)
        self.assertLess(time.monotonic() - began, 10)
        self.assertEqual([p.name for p in lock.iterdir()], [f"{os.getpid()}.x"])

    @unittest.skipIf(os.name == "nt", "the lock goes with its process there")
    def test_a_lock_taken_meanwhile_is_not_taken_over(self):
        """A call finds the lock of a killed one; by the time it acts on that,
        another call has taken the lock over and installs."""
        self.killed_while_it_installs()
        late = self.start("late")
        self.wait_for("late.found")
        second = self.start("second")
        self.wait_for("second.installs")
        (self.tmp / "late.go").touch()
        try:
            late.wait(3)
        except subprocess.TimeoutExpired:
            pass
        both = (self.tmp / "late.installs").exists()
        (self.tmp / "second.go").touch()
        for call in (second, late):
            _, err = call.communicate(timeout=60)
            self.assertEqual(call.returncode, 0, err)
        self.assertFalse(both, "two calls had the lock")
        self.assertFalse((self.home / ".ensure-runtime.lock").exists())

    def killed_while_it_installs(self):
        (self.tmp / "killed.installs").unlink(missing_ok=True)
        self.publish()
        call = self.start("killed")
        self.wait_for("killed.installs")
        os.killpg(call.pid, signal.SIGKILL)
        call.communicate()
        # What it unpacked stays for an hour; the tests look at the rest.
        for left in self.home.glob(".ensure-runtime.*"):
            if left.suffix != ".lock":
                shutil.rmtree(left)

    def wait_for(self, name):
        for _ in range(600):
            if (self.tmp / name).exists():
                return
            time.sleep(0.05)
        self.fail(f"no {name}")

    def start(self, name):
        """The provisioner, with programs that stop it: "late" with what it has
        read of a lock or is about to do to it, the others when they put their
        first file in place. It goes on when there is a file <name>.go."""
        shims = self.tmp / name
        shims.mkdir(exist_ok=True)
        stop = f"""stop() {{
  [ -e "{self.tmp}/$1" ] && return
  touch "{self.tmp}/$1"
  until [ -e "{self.tmp}/{name}.go" ]; do sleep 0.05; done
}}"""
        for program in ("cat", "find", "rm"):
            if name != "late":
                break
            real = shutil.which(program)
            (shims / program).write_text(f"""#!/bin/bash
{stop}
case "$*" in
  */.ensure-runtime.lock*) ;;
  *) exec {real} "$@" ;;
esac
[ {program} = rm ] && stop late.found
{real} "$@"; status=$?
[ {program} = rm ] || stop late.found
exit $status
""")
        (shims / "mv").write_text(f"""#!/bin/bash
{stop}
case "${{!#}}" in
  */.ensure-runtime.*) ;;
  *) stop {name}.installs ;;
esac
exec {shutil.which("mv")} "$@"
""")
        for shim in shims.iterdir():
            shim.chmod(0o755)
        call = subprocess.Popen(["bash", str(_SCRIPTS / "ensure-runtime.sh")], stdout=subprocess.PIPE,
                                stderr=subprocess.PIPE, text=True, start_new_session=True,
                                env={**self.env, "PATH": f"{shims}:{os.environ['PATH']}"})
        self.addCleanup(call.wait)
        self.addCleanup(lambda: call.poll() is None and os.killpg(call.pid, signal.SIGKILL))
        return call

    @unittest.skipUnless(os.name == "nt", "a file is the lock there")
    def test_a_lock_that_cannot_be_made_is_said_at_once(self):
        lock = self.home / ".ensure-runtime.lock"
        lock.mkdir(parents=True)
        began = time.monotonic()
        said = self.provision()
        self.assertEqual(said.returncode, 1, said.stderr)
        self.assertIn(str(lock), said.stderr)
        self.assertNotIn("another call", said.stderr)
        self.assertLess(time.monotonic() - began, 20)


@unittest.skipUnless(os.name == "nt", "Windows PowerShell")
class ModulesOfPowerShell7(_Release):
    """The provisioner as a program starts it that runs in PowerShell 7: Windows
    PowerShell 5.1 inherits its PSModulePath and finds modules there that it
    can't load."""

    def setUp(self):
        super().setUp()
        modules = self.tmp / "7" / "Modules"
        for name, commands in (("Utility", "Get-FileHash"), ("Archive", "Expand-Archive")):
            module = modules / f"Microsoft.PowerShell.{name}"
            module.mkdir(parents=True)
            (module / f"Microsoft.PowerShell.{name}.psd1").write_text(
                "@{ ModuleVersion = '7.0.0.0'; CompatiblePSEditions = @('Core'); PowerShellVersion = '7.0'\n"
                f"  GUID = '1DA87E53-152B-403E-98DC-74D7B4D63D59'; CmdletsToExport = @('{commands}')\n"
                f"  FunctionsToExport = @(); NestedModules = 'No.Such.{name}.dll' }}\n")
        self.env["PSModulePath"] = f"{modules};{os.environ.get('PSModulePath', '')}"

    def test_the_module_path_is_that_of_another_powershell(self):
        """Else the tests below show nothing."""
        shell = runtime.provisioner_command("x", True, os.environ)[0]
        said = subprocess.run([shell, "-NoProfile", "-Command", "Get-FileHash $env:COMSPEC"], env=self.env,
                              capture_output=True, text=True, errors="replace")
        self.assertIn("Get-FileHash", said.stderr)

    def test_it_installs(self):
        self.assert_installed(self.provision())

    def test_it_refuses_another_sha256(self):
        said = self.provision("0" * 64)
        self.assertEqual(said.returncode, 1)
        self.assertIn("sha256 mismatch", said.stderr)

    def test_it_writes_nothing_outside_its_folder(self):
        self.pack({**self.files, "../../outside.txt": b"x"})
        said = self.provision()
        self.assertEqual(said.returncode, 1, said.stderr)
        self.assertIn("outside its folder", said.stderr)
        self.assertEqual(list(self.tmp.rglob("outside.txt")), [])
        self.assertFalse(self.helper.exists())


class Quiet(http.server.SimpleHTTPRequestHandler):
    @staticmethod
    def before(path):
        pass

    def do_GET(self):
        self.before(self.path)
        super().do_GET()

    def log_message(self, *args):
        pass


if __name__ == "__main__":
    unittest.main()
