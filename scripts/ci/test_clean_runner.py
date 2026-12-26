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


def clean_env(**more):
    """This process's environment without its GIT_* variables."""
    env = {k: v for k, v in os.environ.items() if not k.startswith("GIT_")}
    return {**env, **GIT_ENV, **more}


def git(folder, *args):
    subprocess.run(["git", "-C", str(folder), "-c", "protocol.file.allow=always", *args],
                   check=True, capture_output=True, env=clean_env(), timeout=60)


def set_fence(test, folder):
    """Nothing outside folder can be deleted or stopped while the test runs."""
    before = os.environ.get(mod.FENCE)
    os.environ[mod.FENCE] = str(folder)

    def restore():
        if before is None:
            del os.environ[mod.FENCE]
        else:
            os.environ[mod.FENCE] = before

    test.addCleanup(restore)


def replace(test, name, value):
    """Stand value in for mod.name while the test runs."""
    test.addCleanup(setattr, mod, name, getattr(mod, name))
    setattr(mod, name, value)


def setUpModule():
    # A test that sets no folder of its own can delete nothing at all.
    os.environ[mod.FENCE] = ""


def tearDownModule():
    os.environ.pop(mod.FENCE, None)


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
        set_fence(self, self.base)
        self.tmpdir = self.base / "tmpdir"
        self.tmpdir.mkdir()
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

    def run_script(self, phase="end", min_free=0, limit=0.001, actions="true"):
        """The real script, on the folders of this sandbox and no others."""
        args = [sys.executable, str(_SCRIPT), phase,
                "--checkout", str(self.checkout),
                "--temp", str(self.temp),
                "--home", str(self.home),
                "--tmpdir", str(self.tmpdir),
                "--min-free-gb", str(min_free)]
        for name in mod.CACHES:
            args += [f"--{name}-limit-gb", str(limit)]
        env = clean_env(GITHUB_ACTIONS=actions, HOME=str(self.home))
        return subprocess.run(args, capture_output=True, text=True, env=env, timeout=120)

    def output_of(self, call):
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            call()
        return out.getvalue()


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


class Safety(unittest.TestCase):
    # The guards are pure: they are called directly, never through the script,
    # so that a broken guard deletes nothing.

    def setUp(self):
        self._tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self._tmp.cleanup)
        self.base = os.path.realpath(self._tmp.name)
        self.home = os.path.join(self.base, "users/runner")
        os.makedirs(self.home)

    def test_refuses_an_empty_root_or_home_path(self):
        for bad in ("", "/", "relative", self.home, os.path.dirname(self.home), self.base,
                    os.path.join(self.base, "missing")):
            with self.subTest(bad=bad), self.assertRaises(mod.Unsafe):
                mod.safe_root("temp", bad, self.home)
        for bad in ("", "/", "relative"):
            with self.subTest(home=bad), self.assertRaises(mod.Unsafe):
                mod.safe_home(bad)

    def test_accepts_a_folder_beside_the_home(self):
        work = os.path.join(self.base, "work")
        os.mkdir(work)
        self.assertEqual(mod.safe_root("temp", work, self.home), work)


class Fence(Sandbox):
    def test_nothing_outside_the_fence_is_deleted(self):
        set_fence(self, self.checkout)
        device = os.lstat(self.outside).st_dev
        for folder in (str(self.kept), str(self.checkout / ".." / "repo-2")):
            with self.assertRaises(mod.Unsafe):
                mod.remove(folder, device)
        for call in (lambda: mod.empty_temp(str(self.temp)),
                     lambda: mod.clean_checkout(str(self.outside)),
                     lambda: mod.detach_images([str(self.temp)]),
                     lambda: mod.stop_processes([str(self.temp)])):
            with self.assertRaises(mod.Unsafe):
                call()
        self.assertTrue(self.kept.exists())

    def test_an_empty_fence_refuses_everything(self):
        set_fence(self, "")
        with self.assertRaises(mod.Unsafe):
            mod.fenced(str(self.kept))


class Guards(Sandbox):
    def test_runs_only_in_github_actions(self):
        junk = write(self.checkout / "notes.txt")
        self.assertEqual(self.run_script(actions="").returncode, 1)
        self.assertTrue(junk.exists())

    def test_nothing_is_cleaned_while_something_is_mounted_below(self):
        built = write(self.checkout / "target/nanosb")
        in_submodule = write(self.checkout / "deps/library/lib.so")
        staged = write(self.temp / "staged")
        replace(self, "mount_points", lambda: [str(self.checkout / "deps/library/mnt"),
                                               str(self.temp / "mnt")])
        out = self.output_of(lambda: (mod.clean_checkout(str(self.checkout)),
                                      mod.empty_temp(str(self.temp))))
        self.assertEqual(out.count("still mounted under it"), 2, out)
        self.assertTrue(built.exists() and in_submodule.exists() and staged.exists())

    def test_reads_mount_points_of_both_systems(self):
        listed = (b"/dev/disk3s1 on / (apfs, sealed)\n"
                  b"/dev/disk4 on /Volumes/My (1) (hfs, local)\n"
                  b"proc on /proc type proc (rw,nosuid)\n")
        replace(self, "subprocess", type("Stub", (), {"run": staticmethod(
            lambda command, **_: subprocess.CompletedProcess(command, 0, stdout=listed))}))
        self.assertEqual(mod.mount_points(), ["/", "/Volumes/My (1)", "/proc"])

    def test_a_failed_git_clean_still_cleans_the_submodules(self):
        kept = write(self.checkout / "target/nanosb")
        gone = write(self.checkout / "deps/library/lib.so")
        real = mod.git

        def fail_at_the_top(folder, *args):
            if folder == str(self.checkout) and args[0] == "clean":
                raise subprocess.CalledProcessError(1, "git", stderr=b"denied")
            return real(folder, *args)

        replace(self, "git", fail_at_the_top)
        out = self.output_of(lambda: mod.clean_checkout(str(self.checkout)))
        self.assertIn("git could not clean", out)
        self.assertTrue(kept.exists())
        self.assertFalse(gone.exists())

    def test_a_checkout_without_git_is_a_warning(self):
        out = self.output_of(lambda: mod.clean_checkout(str(self.outside)))
        self.assertIn("it has no .git", out)
        self.assertTrue(self.kept.exists())


class OwnTmp(Sandbox):
    def test_removes_only_the_folders_our_scripts_make(self):
        ours = write(self.tmpdir / "nanosb-ci-bundle.abc123/bin/gvproxy")
        other = write(self.tmpdir / "somebody-else/file")
        same_name_file = write(self.tmpdir / "nanosb-desktop.file")
        (self.tmpdir / "guest-test.link").symlink_to(self.outside)
        result = self.run_script()
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertFalse(ours.parent.parent.exists())
        self.assertTrue(other.exists() and same_name_file.exists() and self.kept.exists())
        self.assertTrue((self.tmpdir / "guest-test.link").is_symlink())


class FreeSpace(Sandbox):
    def clean(self, phase, min_free, free=None):
        return mod.clean(phase, str(self.checkout), str(self.temp), str(self.home),
                         {name: mod.GB for name in mod.CACHES}, min_free, free=free)

    def test_a_start_with_too_little_free_fails_with_a_plain_message(self):
        junk = write(self.temp / "junk")
        result = self.run_script("start", min_free=10 ** 9)
        self.assertEqual(result.returncode, 1)
        self.assertIn("::error::Only", result.stdout)
        self.assertFalse(junk.exists())  # it cleaned before it judged

    def test_under_the_minimum_the_start_empties_every_cache_and_judges_again(self):
        cached = write(self.home / ".npm/_cacache/small")
        replace(self, "stop_processes", lambda roots: None)
        replace(self, "detach_images", lambda roots: None)
        out = self.output_of(lambda: self.assertTrue(
            self.clean("start", 100, free=lambda: 50 if cached.exists() else 200)))
        self.assertFalse(cached.exists())
        self.assertIn("emptying every named cache", out)

    def test_the_end_never_fails_for_space(self):
        self.assertEqual(self.run_script("end", min_free=10 ** 9).returncode, 0)

    def test_a_failing_part_is_a_warning_and_the_rest_runs(self):
        junk = write(self.temp / "junk")
        replace(self, "stop_processes", lambda roots: 1 / 0)
        replace(self, "detach_images", lambda roots: None)
        out = self.output_of(lambda: self.assertTrue(self.clean("end", 0)))
        self.assertIn("::warning::stopping processes failed", out)
        self.assertFalse(junk.exists())


class Processes(Sandbox):
    def program(self, path):
        # Built here: a copy of a system program does not run on every system.
        source = write(self.base / "wait.c",
                       "#include <unistd.h>\nint main(void) { sleep(60); return 0; }\n")
        path.parent.mkdir(parents=True, exist_ok=True)
        subprocess.run(["cc", "-o", str(path), str(source)], check=True, capture_output=True,
                       timeout=60)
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
        set_fence(self, "/job")  # hdiutil is a stand-in: nothing is run
        calls = []

        def run(command, **_):
            calls.append(command)
            return subprocess.CompletedProcess(command, 0, stdout=self.INFO)

        with contextlib.redirect_stdout(io.StringIO()):
            mod.detach_images(["/job/repo", "/job/_temp"], run=run)
        self.assertEqual(calls[1:], [["hdiutil", "detach", "/dev/disk4", "-force"],
                                     ["hdiutil", "detach", "/dev/disk5", "-force"]])

    def test_a_failed_detach_is_a_warning_and_the_next_is_tried(self):
        set_fence(self, "/job")
        calls = []

        def run(command, **options):
            calls.append(command)
            if command[2:3] == ["/dev/disk4"]:
                raise subprocess.TimeoutExpired(command, options["timeout"])
            return subprocess.CompletedProcess(command, 1, stdout=self.INFO)

        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            mod.detach_images(["/job/repo", "/job/_temp"], run=run)
        self.assertEqual(len(calls), 3)
        self.assertEqual(out.getvalue().count("could not detach"), 2)


if __name__ == "__main__":
    unittest.main()
