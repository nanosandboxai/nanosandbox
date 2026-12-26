"""Unit tests for clean-runner.py, on throwaway folders only
(run: python3 -m unittest discover -s scripts/ci -p 'test_*.py')."""
import contextlib
import importlib.util
import io
import os
import plistlib
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

_HERE = Path(__file__).resolve().parent
_SCRIPT = _HERE / "clean-runner.py"
_spec = importlib.util.spec_from_file_location("clean_runner", _SCRIPT)
mod = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(mod)

GIT_ENV = {
    "GIT_CONFIG_GLOBAL": os.devnull, "GIT_CONFIG_NOSYSTEM": "1",
    "GIT_AUTHOR_NAME": "t", "GIT_AUTHOR_EMAIL": "t@example.invalid",
    "GIT_COMMITTER_NAME": "t", "GIT_COMMITTER_EMAIL": "t@example.invalid",
}


def git(folder, *args):
    subprocess.run(["git", "-C", str(folder), "-c", "protocol.file.allow=always", *args],
                   check=True, capture_output=True, env={**os.environ, **GIT_ENV})


def write(path, text="x"):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text)
    return path


class Sandbox(unittest.TestCase):
    """A fake runner: HOME, a checkout with a submodule, a temp folder, and
    `outside`, which no clean-up may touch."""

    def setUp(self):
        self._tmp = tempfile.TemporaryDirectory()
        self.base = Path(os.path.realpath(self._tmp.name))
        self.home = self.base / "home"
        self.temp = self.base / "work/_temp"
        self.checkout = self.base / "work/repo"
        self.outside = self.base / "outside"
        self.kept = write(self.outside / "keep.txt", "precious")
        self.temp.mkdir(parents=True)
        self.home.mkdir()

        library = self.base / "library"
        library.mkdir()
        git(library, "init", "-q")
        write(library / "lib.c")
        write(library / ".gitignore", "*.so\n")
        git(library, "add", "-A")
        git(library, "commit", "-qm", "library")

        self.checkout.mkdir()
        git(self.checkout, "init", "-q")
        write(self.checkout / "src/main.rs")
        write(self.checkout / ".gitignore", "target/\n")
        git(self.checkout, "submodule", "add", "-q", str(library), "deps/library")
        git(self.checkout, "add", "-A")
        git(self.checkout, "commit", "-qm", "project")

    def tearDown(self):
        for folder, names, _ in os.walk(self.base):
            for name in names:
                path = os.path.join(folder, name)
                if not os.path.islink(path):
                    os.chmod(path, 0o755)
        self._tmp.cleanup()

    def run_script(self, phase="end", min_free=0, limit=0.001, actions="true", **paths):
        args = [sys.executable, str(_SCRIPT), phase,
                "--checkout", str(paths.get("checkout", self.checkout)),
                "--temp", str(paths.get("temp", self.temp)),
                "--home", str(paths.get("home", self.home)),
                "--min-free-gb", str(min_free)]
        for name in mod.CACHES:
            args += [f"--{name}-limit-gb", str(limit)]
        env = {**os.environ, **GIT_ENV, "GITHUB_ACTIONS": actions, "HOME": str(self.home)}
        return subprocess.run(args, capture_output=True, text=True, env=env)


class Checkout(Sandbox):
    def test_removes_untracked_and_ignored_files_also_in_submodules(self):
        junk = [write(self.checkout / "target/debug/nanosb"),
                write(self.checkout / "dist/app.dmg"),
                write(self.checkout / "deps/library/libkrunfw.so"),
                write(self.checkout / "deps/library/kernel/build.o")]
        (self.checkout / "target/link").symlink_to(self.outside)
        (self.checkout / "deps/library/link").symlink_to(self.outside)
        result = self.run_script()
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        for path in junk:
            self.assertFalse(path.exists(), path)
        self.assertTrue((self.checkout / "src/main.rs").exists())
        self.assertTrue((self.checkout / "deps/library/lib.c").exists())
        self.assertEqual(self.kept.read_text(), "precious")
        self.assertIn("free before cleaning:", result.stdout)
        self.assertIn("free after cleaning:", result.stdout)

    def test_a_folder_inside_a_repository_is_not_cleaned(self):
        nested = self.checkout / "src"
        untracked = write(self.checkout / "notes.txt")
        mod.clean_checkout(str(nested))
        self.assertTrue(untracked.exists())


class Temp(Sandbox):
    def test_empties_the_temp_folder_but_keeps_the_runners_files(self):
        sdk_home = write(self.temp / "sdk-home/.nanosandbox/bin/gvproxy")
        readonly = write(self.temp / "modules/pkg/file.go")
        os.chmod(readonly.parent, 0o500)
        (self.temp / "out").symlink_to(self.outside)
        (self.temp / "sdk-home/out").symlink_to(self.kept)
        runner = write(self.temp / "_runner_file_commands/set_env")
        credentials = write(self.temp / "git-credentials-1.config")
        result = self.run_script()
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertEqual(sorted(os.listdir(self.temp)),
                         ["_runner_file_commands", "git-credentials-1.config"])
        self.assertFalse(sdk_home.exists())
        self.assertTrue(runner.exists() and credentials.exists())
        self.assertEqual(self.kept.read_text(), "precious")


class Caches(Sandbox):
    def fill(self, relative, size=3 * 1024 * 1024):
        path = self.home / relative
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(os.urandom(size))
        return path

    def test_a_cache_over_its_limit_is_emptied_and_only_its_content(self):
        cached = [self.fill(".cargo/registry/cache/index/a.crate"), self.fill(".cargo/git/db/b"),
                  self.fill(".npm/_cacache/c"), self.fill("go/pkg/mod/m/d"),
                  self.fill(".cache/nanosandbox/libkrun/target/libkrun.a")]
        os.chmod(self.home / "go/pkg/mod/m", 0o500)
        (self.home / ".cargo/registry/src").mkdir()
        (self.home / ".cargo/registry/src/out").symlink_to(self.outside)
        kept = [self.fill(".cargo/bin/cargo"), self.fill(".cargo/credentials.toml"),
                self.fill(".cargo/config.toml"), self.fill(".npmrc"),
                self.fill(".rustup/toolchains/t/rustc"), self.fill(".nanosandbox/lib/libkrun.a")]
        result = self.run_script()
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        for path in cached:
            self.assertFalse(path.exists(), path)
        for path in kept:
            self.assertTrue(path.exists(), path)
        self.assertTrue((self.home / ".cargo/registry/cache").is_dir())
        self.assertFalse((self.home / ".cache/nanosandbox/libkrun").exists())
        self.assertEqual(self.kept.read_text(), "precious")

    def test_a_cache_under_its_limit_stays(self):
        path = self.fill(".npm/_cacache/c")
        self.assertEqual(self.run_script(limit=1).returncode, 0)
        self.assertTrue(path.exists())

    def test_a_cache_folder_that_is_a_link_is_left(self):
        big = self.outside / "big"
        big.write_bytes(os.urandom(3 * 1024 * 1024))
        (self.home / ".npm").mkdir()
        (self.home / ".npm/_cacache").symlink_to(self.outside)
        (self.home / "go").symlink_to(self.outside)
        (self.outside / "pkg/mod").mkdir(parents=True)
        inside_link = write(self.outside / "pkg/mod/file")
        result = self.run_script(limit=0)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertTrue(big.exists() and inside_link.exists() and self.kept.exists())
        self.assertIn("a link leads elsewhere", result.stdout)


class Safety(Sandbox):
    def test_refuses_an_empty_root_or_home_path(self):
        junk = write(self.temp / "junk")
        for name, bad in [("checkout", ""), ("checkout", "/"), ("checkout", self.home),
                          ("checkout", self.base), ("temp", ""), ("temp", "/"),
                          ("temp", self.home), ("temp", "relative"), ("home", ""), ("home", "/")]:
            with self.subTest(name=name, bad=str(bad)):
                result = self.run_script(**{name: bad})
                self.assertEqual(result.returncode, 1, result.stdout)
                self.assertIn("not cleaning:", result.stdout)
                self.assertTrue(junk.exists())

    def test_runs_only_in_github_actions(self):
        junk = write(self.checkout / "notes.txt")
        self.assertEqual(self.run_script(actions="").returncode, 1)
        self.assertTrue(junk.exists())


class FreeSpace(Sandbox):
    def test_a_start_with_too_little_free_fails_with_a_plain_message(self):
        junk = write(self.temp / "junk")
        result = self.run_script("start", min_free=10 ** 9)
        self.assertEqual(result.returncode, 1)
        self.assertIn("::error::Only", result.stdout)
        self.assertFalse(junk.exists())  # it cleaned before it judged

    def test_the_end_never_fails_for_space(self):
        self.assertEqual(self.run_script("end", min_free=10 ** 9).returncode, 0)

    def test_a_failing_part_is_a_warning_and_the_rest_runs(self):
        junk = write(self.temp / "junk")
        stop, mod.stop_processes = mod.stop_processes, lambda roots: 1 / 0
        try:
            out = io.StringIO()
            with contextlib.redirect_stdout(out):
                ok = mod.clean("end", str(self.checkout), str(self.temp), str(self.home),
                               {name: mod.GB for name in mod.CACHES}, 0)
        finally:
            mod.stop_processes = stop
        self.assertTrue(ok)
        self.assertIn("::warning::stopping processes failed", out.getvalue())
        self.assertFalse(junk.exists())


class Processes(Sandbox):
    def program(self, path):
        # Built here: a copy of a system program does not run on every system.
        source = write(self.base / "wait.c",
                       "#include <unistd.h>\nint main(void) { sleep(60); return 0; }\n")
        path.parent.mkdir(parents=True, exist_ok=True)
        subprocess.run(["cc", "-o", str(path), str(source)], check=True, capture_output=True)
        child = subprocess.Popen([str(path)])
        self.addCleanup(child.wait)
        self.addCleanup(child.kill)
        return child

    def test_stops_only_programs_of_the_job(self):
        built = self.program(self.checkout / "target/nanosb-runtime")
        staged = self.program(self.temp / "sdk-home/gvproxy")
        other = self.program(self.outside / "gvproxy")
        for child in (built, staged, other):
            self.assertIsNone(child.poll())
        result = self.run_script()
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIsNotNone(built.wait(timeout=10))
        self.assertIsNotNone(staged.wait(timeout=10))
        self.assertIsNone(other.poll())


class DiskImages(unittest.TestCase):
    INFO = plistlib.dumps({"images": [
        {"image-path": "/job/repo/target/rw.dmg", "system-entities": [
            {"dev-entry": "/dev/disk4s1", "mount-point": "/Volumes/dmg.x"},
            {"dev-entry": "/dev/disk4"}]},
        {"image-path": "/elsewhere/a.dmg", "system-entities": [
            {"dev-entry": "/dev/disk5", "mount-point": "/job/_temp/mnt"}]},
        {"image-path": "/elsewhere/b.dmg", "system-entities": [
            {"dev-entry": "/dev/disk6", "mount-point": "/Volumes/Other"}]},
        {"image-path": "/job/repo-2/c.dmg", "system-entities": [{"dev-entry": "/dev/disk7"}]},
    ]})

    def test_detaches_only_the_images_of_the_job(self):
        calls = []

        def run(command, **_):
            calls.append(command)
            return subprocess.CompletedProcess(command, 0, stdout=self.INFO)

        with contextlib.redirect_stdout(io.StringIO()):
            mod.detach_images(["/job/repo", "/job/_temp"], run=run)
        self.assertEqual(calls[1:], [["hdiutil", "detach", "/dev/disk4", "-force"],
                                     ["hdiutil", "detach", "/dev/disk5", "-force"]])


if __name__ == "__main__":
    unittest.main()
