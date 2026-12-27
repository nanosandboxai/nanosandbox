"""ManagedRuntime: helper lookup, provisioning and lifecycle, for both the
POSIX and the Windows branch (the OS decisions take a ``windows`` flag, so
both branches run on every OS)."""

import functools
import hashlib
import http.server
import os
import shutil
import subprocess
import sys
import tempfile
import textwrap
import threading
import unittest
import zipfile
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


@unittest.skipUnless(os.name == "nt", "Windows PowerShell")
class ModulesOfPowerShell7(unittest.TestCase):
    """The provisioner as a program starts it that runs in PowerShell 7: Windows
    PowerShell 5.1 inherits its PSModulePath and finds modules there that it
    can't load."""

    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.tmp = Path(folder.name)
        modules = self.tmp / "7" / "Modules"
        for name, commands in (("Utility", "Get-FileHash"), ("Archive", "Expand-Archive")):
            module = modules / f"Microsoft.PowerShell.{name}"
            module.mkdir(parents=True)
            (module / f"Microsoft.PowerShell.{name}.psd1").write_text(
                "@{ ModuleVersion = '7.0.0.0'; CompatiblePSEditions = @('Core'); PowerShellVersion = '7.0'\n"
                f"  GUID = '1DA87E53-152B-403E-98DC-74D7B4D63D59'; CmdletsToExport = @('{commands}')\n"
                f"  FunctionsToExport = @(); NestedModules = 'No.Such.{name}.dll' }}\n")
        self.env = {**os.environ, "PSModulePath": f"{modules};{os.environ.get('PSModulePath', '')}"}
        self.served = self.tmp / "release" / "v1.2.3"
        self.served.mkdir(parents=True)
        self.bundle = self.served / "nanosandbox-runtime-windows-amd64.zip"
        with zipfile.ZipFile(self.bundle, "w", zipfile.ZIP_DEFLATED) as bundle:
            bundle.writestr("bin/", "")
            bundle.writestr("bin/nanosb-runtime.exe", b"new" * 1000)
            bundle.writestr("bin/krun-init", b"\0\1\2")
        handler = functools.partial(Quiet, directory=str(self.tmp / "release"))
        server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), handler)
        self.addCleanup(server.server_close)
        self.addCleanup(server.shutdown)
        threading.Thread(target=server.serve_forever, daemon=True).start()
        self.env.update(NANOSB_HOME=str(self.tmp / "home"), NANOSB_VERSION="1.2.3",
                        NANOSB_RUNTIME_URL=f"http://127.0.0.1:{server.server_port}")
        for name in ("NANOSB_OFFLINE", "NANOSB_RUNTIME_SHA256"):
            self.env.pop(name, None)

    def provision(self, sha256):
        (self.served / f"{self.bundle.name}.sha256").write_text(f"{sha256}  {self.bundle.name}\n")
        command = runtime.provisioner_command(str(_SCRIPTS / "ensure-runtime.ps1"), True, os.environ)
        return subprocess.run(command, env=self.env, capture_output=True, text=True, errors="replace")

    def test_the_module_path_is_that_of_another_powershell(self):
        """Else the tests below show nothing."""
        shell = runtime.provisioner_command("x", True, os.environ)[0]
        said = subprocess.run([shell, "-NoProfile", "-Command", "Get-FileHash $env:COMSPEC"], env=self.env,
                              capture_output=True, text=True, errors="replace")
        self.assertIn("Get-FileHash", said.stderr)

    def test_it_installs_over_what_is_there(self):
        old = self.tmp / "home" / "bin" / "krun-init"
        old.parent.mkdir(parents=True)
        old.write_bytes(b"old and longer")
        said = self.provision(hashlib.sha256(self.bundle.read_bytes()).hexdigest().upper())
        self.assertEqual(said.returncode, 0, said.stderr)
        self.assertEqual((old.parent / "nanosb-runtime.exe").read_bytes(), b"new" * 1000)
        self.assertEqual(old.read_bytes(), b"\0\1\2")

    def test_it_refuses_another_sha256(self):
        said = self.provision("0" * 64)
        self.assertEqual(said.returncode, 1)
        self.assertIn("sha256 mismatch", said.stderr)
        self.assertFalse((self.tmp / "home").exists())

    def test_it_writes_nothing_outside_its_folder(self):
        with zipfile.ZipFile(self.bundle, "a") as bundle:
            bundle.writestr("../outside.txt", "x")
        said = self.provision(hashlib.sha256(self.bundle.read_bytes()).hexdigest())
        self.assertEqual(said.returncode, 1, said.stderr)
        self.assertIn("outside its folder", said.stderr)
        self.assertFalse((self.tmp / "outside.txt").exists())
        self.assertFalse((self.tmp / "home" / "bin" / "nanosb-runtime.exe").exists())


class Quiet(http.server.SimpleHTTPRequestHandler):
    def log_message(self, *args):
        pass


if __name__ == "__main__":
    unittest.main()
