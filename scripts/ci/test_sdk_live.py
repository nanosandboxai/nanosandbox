"""The live tests of the language SDKs, without a sandbox: the corpus, the list
of missing methods, and scripts/sdk/live.py (run: python3 -m unittest discover
-s scripts/ci -p 'test_*.py')."""
import contextlib
import importlib.util
import io
import json
import os
import re
import shutil
import signal
import subprocess
import sys
import tempfile
import time
import unittest
from pathlib import Path
from unittest import mock

ROOT = Path(__file__).resolve().parents[2]
_spec = importlib.util.spec_from_file_location("sdk_live", ROOT / "scripts/sdk/live.py")
live = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(live)

OPS = json.loads((ROOT / "sdk/conformance/live-methods.json").read_text("utf-8"))["ops"]
CASES = {p.stem: json.loads(p.read_text("utf-8")) for p in sorted((ROOT / "sdk/conformance/live").glob("*.json"))}
# Steps of the drivers themselves, not calls of an SDK.
OWN = {"join", "seen", "host_read", "host_write"}
# Where the public methods of each SDK are, and how one is declared.
SOURCES = {
    "python": ("python/nanosandbox/*.py", r"^    (?:async )?def {}\("),
    "typescript": ("typescript/nanosandbox/*.mjs",
                   r"^  (?:static )?(?:(?:async )?\*? ?{}(?:<[^>]*>)?\([^)]*\) \{|{}(?:: | = )(?:async )?(?:\(|\w+ =>))"),
    "go": ("go/nanosandbox/*.go", r"^func \(\w+ \*?\w+(?:\[\w+\])?\) {}\("),
    "ruby": ("ruby/lib/*.rb", r"^    def (?:self\.)?{}\b(?![?!=])"),
    "java": ("java/src/main/java/nanosandbox/*.java",
             r"^ +public (?:(?:static|final|synchronized) )*(?:<[^(]*> )?[\w.<>\[\], ?]+ {}\("),
    "kotlin": ("kotlin/src/nanosandbox/*.kt", r"^ +(?:(?:suspend|inline|override|open) )*fun (?:<[^(]*> )?{}\("),
    "dotnet": ("dotnet/nanosandbox/*.cs",
               r"^    public (?:(?:static|async|virtual|override|sealed) )*[\w.<>\[\], ?]+ {}(?:<[^(]*>)?\("),
}


def declares(language, name, text):
    return bool(re.search(SOURCES[language][1].replace("{}", re.escape(name)), text, re.M))


def spelled(name, language):
    if language in ("python", "ruby"):
        return name
    words = name.split("_")
    head = words[0].capitalize() if language == "go" else words[0]
    return head + "".join(w.capitalize() for w in words[1:])


class LiveCorpus(unittest.TestCase):
    def test_every_step_is_known(self):
        self.assertTrue(CASES)
        used = {step["op"] for case in CASES.values() for step in case["steps"]}
        self.assertEqual(used - OWN, set(OPS), "live/*.json and live-methods.json differ")

    def test_the_check_knows_the_ways_to_declare_a_method(self):
        there = {
            "python": ["    def go(self)", "    async def go(self)"],
            "typescript": ["  async go(a) {", "  go(a) {", "  static async go() {", "  async *go() {",
                           "  go: async (a) =>"],
            "go": ["func (b *Box) go(", "func (b Box) go("],
            "ruby": ["    def go(a)", "    def go\n", "    def self.go(a)"],
            "java": ["    public Json go(", "  public static final int go(", "    public <T> List<T> go(",
                     "    public Map<String, Json> go(", "    public synchronized byte[] go("],
            "kotlin": ["    fun go(", "    suspend fun go(", "    inline fun <T> go("],
            "dotnet": ["    public void go(", "    public static async Task<int> go(", "    public T go<T>(",
                       "    public Dictionary<String, int> go("],
        }
        not_there = {
            "python": ["    def gone(self)", "        go(1)"],
            "typescript": ["    await go(a)", "  gone() {", "  go(a);"],
            "go": ["func (b *Box) gone(", "func go("], "ruby": ["    def gone", "    def go?"],
            "java": ["    private Json go(", "    Json go(", "    public Json gone("],
            "kotlin": ["    private fun go(", "    fun gone("],
            "dotnet": ["    private void go(", "    public void gone("],
        }
        self.assertEqual((set(there), set(not_there)), (set(SOURCES), set(SOURCES)))
        for lines, expected in ((there, True), (not_there, False)):
            for language, texts in lines.items():
                for text in texts:
                    with self.subTest(language=language, text=text):
                        self.assertEqual(declares(language, "go", text), expected)

    def test_background_steps(self):
        for name, case in CASES.items():
            self.assertTrue(case["steps"], f"{name} has no steps")
            joined = {step["of"] for step in case["steps"] if step["op"] == "join"}
            started = set()
            for step in case["steps"]:
                if step["op"] in ("join", "seen"):
                    self.assertIn(step["of"], started, name)
                if "start" in step:
                    started.add(step["start"])
                    if {"expect", "error"} & set(step):
                        self.assertIn(step["start"], joined, f"{name}: never joined, so never checked")
                self.assertFalse("expect" in step and "error" in step, f"{name}: {step}")

    def test_a_sandbox_stays_small(self):
        for name, case in CASES.items():
            for step in case["steps"]:
                self.assertFalse({"cpus", "memory_mb"} & set(step.get("spec", {})), name)

    def test_the_missing_methods_are_the_listed_ones(self):
        """In both directions: a method that goes away or is added changes the list."""
        self.assertEqual(set(SOURCES), set(live.LANGUAGES))
        for language, (files, _) in SOURCES.items():
            text = "\n".join(p.read_text("utf-8") for p in sorted((ROOT / "sdk").glob(files)))
            for op, entry in OPS.items():
                name = entry.get("names", {}).get(language) or spelled(entry["method"], language)
                there = declares(language, name, text)
                missing = language in entry.get("missing", [])
                with self.subTest(language=language, method=name):
                    self.assertNotEqual(there, missing, "in the SDK" if there else "not in the SDK")


class Runner(unittest.TestCase):
    def test_every_language_has_files_on_every_system(self):
        for platform in ("macos", "linux", "windows"):
            for language in live.LANGUAGES:
                files = live.listed_files(ROOT, language, platform)
                self.assertTrue(files, f"{language} on {platform}")
                for file in files:
                    self.assertTrue((ROOT / "sdk" / language / file).is_file(), file)

    def test_the_command_names_every_listed_file(self):
        for language in set(live.LANGUAGES) - {"go", "kotlin"}:  # they run a folder, a program
            files = live.listed_files(ROOT, language, "linux")
            said = " ".join(live.command(language, files, which=lambda tool: tool))
            for file in files:
                self.assertIn(Path(file).stem, said)

    def test_an_installed_package_named_tests_is_not_taken_for_ours(self):
        files = live.listed_files(ROOT, "python", "linux")
        self.assertTrue(files)
        with tempfile.TemporaryDirectory() as other:
            (Path(other) / "tests").mkdir()
            (Path(other) / "tests/__init__.py").touch()
            env = {**os.environ, "PYTHONPATH": other, "PYTHONDONTWRITEBYTECODE": "1"}
            said = subprocess.run([*live.command("python", files), "-k", "no_such_test"], cwd=ROOT / "sdk/python",
                                  env=env, capture_output=True, text=True)
        self.assertIn("Ran 0 tests", said.stderr)
        self.assertNotIn("No module named", said.stderr)

    def test_a_missing_toolchain_fails_and_is_named(self):
        self.assertEqual(live.missing_tools("java", which=lambda tool: None),
                         ["java is not on the PATH", "mvn is not on the PATH"])
        with mock.patch.object(live, "missing_tools", lambda language: ["mvn is not on the PATH"]):
            passed, _, said = live.run("java", ROOT / "sdk", {}, None, "0", 1)
        self.assertFalse(passed)
        self.assertEqual(said, "java: mvn is not on the PATH\n")

    def test_a_tool_that_does_not_run_is_missing(self):
        """As macOS's /usr/bin/java without a JDK: it is there, and fails."""
        version, problem = live.ask_tool("java", "--no-such-option", which=lambda tool: sys.executable)
        self.assertIsNone(version)
        self.assertIn("java does not run (exit status 2)", problem)
        version, problem = live.ask_tool("java", "--version", which=lambda tool: sys.executable)
        self.assertEqual((version.split()[0], problem), ("Python", None))

    def test_a_python_that_is_too_old_is_named(self):
        self.assertEqual(live.this_python((3, 9, 6, "final", 0)), ("Python 3.9.6", None))
        old = f"Python 3.8.20 ({sys.executable}) is too old: 3.9 or newer is needed"
        self.assertEqual(live.this_python((3, 8, 20, "final", 0)), (None, old))
        with mock.patch.object(live, "this_python", lambda: (None, old)):
            self.assertEqual(live.missing_tools("python"), [old])
        said = subprocess.run([sys.executable, str(ROOT / "scripts/sdk/live.py"), "--tools", "python"],
                              capture_output=True, text=True)
        self.assertEqual((said.returncode, said.stderr), (0, ""))
        self.assertEqual(said.stdout, "python: Python %d.%d.%d\n" % sys.version_info[:3])

    def test_the_arguments_after_the_files_are_minitests(self):
        ruby = shutil.which("ruby")
        if not ruby:
            self.skipTest("no ruby")
        with tempfile.TemporaryDirectory() as tmp:
            Path(tmp, "a.rb").write_text("puts 'a'")
            Path(tmp, "b.rb").write_text("puts 'b'; at_exit { p ARGV }")
            cmd = live.command("ruby", ["a.rb", "b.rb"], which=lambda tool: ruby)
            said = subprocess.run(cmd, cwd=tmp, capture_output=True, text=True, check=True).stdout
        self.assertEqual(said.split(), ["a", "b", '["-v"]'])

    def test_kotlin_leaves_no_daemon_that_cannot_be_found(self):
        cmd = live.command("kotlin", ["e2e/E2E.kt"], Path("/a b", live.mark("kt5a")))
        self.assertIn("-Pkotlin.compiler.execution.strategy=in-process", cmd)
        self.assertIn('-Dorg.gradle.jvmargs=-Xmx1g "-Djava.io.tmpdir=/a b/nsb-kt5a-gradle"', cmd)

    def main(self, *args, build=lambda *args: None):
        """live.main() with a helper and a home of the test; what run() got, what is left."""
        ran = []
        with tempfile.TemporaryDirectory() as tmp:
            def run(language, *rest):
                ran.append(language)
                return True, 0.0, ""
            argv = ["live.py", "--helper", sys.executable, "--home", tmp, *args]
            temp = Path(tmp, "temp")
            temp.mkdir()
            before = signal.getsignal(signal.SIGTERM)
            try:
                with mock.patch.object(sys, "argv", argv), mock.patch.object(tempfile, "tempdir", str(temp)), \
                        mock.patch.object(live, "build_bundle", build), mock.patch.object(live, "run", run), \
                        contextlib.redirect_stdout(io.TextIOWrapper(io.BytesIO())):
                    try:
                        live.main()
                    except subprocess.CalledProcessError:
                        pass
            finally:
                signal.signal(signal.SIGTERM, before)
            return ran, sorted(p.name for p in temp.iterdir())

    def test_a_language_named_twice_runs_once(self):
        self.assertEqual(self.main("go", "python", "go"), (["go", "python"], []))

    def test_a_failed_bundle_leaves_nothing(self):
        def build(*args):
            raise subprocess.CalledProcessError(1, "build")
        self.assertEqual(self.main("go", build=build), ([], []))

    def test_the_users_own_home_is_refused(self):
        with tempfile.TemporaryDirectory() as user:
            real = Path(user, ".nanosandbox")
            real.mkdir()
            Path(user, "link").symlink_to(real)
            self.assertTrue(live.is_real_home(real, Path(user)))
            self.assertTrue(live.is_real_home(Path(user, "link"), Path(user)))
            Path(user, "other").mkdir()
            self.assertFalse(live.is_real_home(Path(user, "other"), Path(user)))
            shouted = Path(user, ".NANOSANDBOX")  # the same folder on macOS and Windows
            if shouted.exists():
                self.assertTrue(live.is_real_home(shouted, Path(user)))
            res = subprocess.run(
                [sys.executable, str(ROOT / "scripts/sdk/live.py"), "--helper", sys.executable, "--home", str(real)],
                capture_output=True, text=True, env={**os.environ, "HOME": user, "USERPROFILE": user})
        self.assertEqual(res.returncode, 2)
        self.assertIn("is your own", res.stderr)

    def test_a_missing_helper_fails_before_anything_starts(self):
        with tempfile.TemporaryDirectory() as home:
            res = subprocess.run(
                [sys.executable, str(ROOT / "scripts/sdk/live.py"), "--helper", f"{home}/none", "--home", home],
                capture_output=True, text=True)
        self.assertEqual(res.returncode, 2)
        self.assertIn("no helper", res.stderr)


class Sweep(unittest.TestCase):
    """What a run left behind, in a home the test makes."""

    RUN = "go1"

    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.home = Path(tmp.name)

    def make(self, *names, kind="sandboxes", listed=True):
        for name in names:
            folder = self.home / kind / name
            folder.mkdir(parents=True)
            if listed:
                (folder / "state.json").write_text("{}")

    def names(self, kind="sandboxes"):
        return sorted(p.name for p in (self.home / kind).glob("*"))

    def helper(self, home, run):
        """Removes what the helper lists, as clean_up in live.py of the Python SDK."""
        self.assertEqual((home, run), (self.home, self.RUN))
        for path in live.left_of(home, run):
            if path.parent.name != "sandboxes" or (path / "state.json").exists():
                shutil.rmtree(path)

    def test_only_this_run_is_removed(self):
        others = ["go", "go1x", "go10", "go10-a", "ago1", "go1x-a", "py1-a", "one"]
        self.make("go1", "go1-a", "go1-smoke-restored", *others)
        self.make("go1-cut", listed=False)
        self.make("go1x-cut", listed=False)
        self.make("go1-s", "go1x-s", kind="snapshots")
        self.make("go1-v", "go1x-v", kind="volumes")
        self.assertEqual(self.sweep(self.helper, seconds=10), [])
        self.assertEqual(self.names(), sorted([*others, "go1x-cut"]))
        self.assertEqual(self.names("snapshots") + self.names("volumes"), ["go1x-s", "go1x-v"])

    def test_nothing_left_asks_no_helper(self):
        self.make("go1x")
        self.assertEqual(live.sweep(self.home, self.RUN, None), [])

    def test_a_sandbox_that_is_still_starting_is_waited_for(self):
        self.make("go1-a", listed=False)
        calls = []

        def helper(home, run):
            calls.append(run)
            self.helper(home, run)
            if len(calls) == 2:
                (self.home / "sandboxes/go1-a/state.json").write_text("{}")

        self.assertEqual(self.sweep(helper, seconds=10, grace=10), [])
        self.assertEqual((len(calls), self.names()), (3, []))

    def sweep(self, helper, **options):
        return live.sweep(self.home, self.RUN, helper, **{"seconds": 0.3, "pause": 0.05, "grace": 0.1, **options})

    def test_a_refusal_is_not_the_end(self):
        """A supervisor that still starts refuses even a forced remove."""
        self.make("go1-a")
        calls = []

        def helper(home, run):
            calls.append(run)
            if len(calls) < 3:
                raise live.CleanFailed("go1-a: invalid_state: it is starting")
            self.helper(home, run)

        self.assertEqual(self.sweep(helper, seconds=10), [])
        self.assertEqual((len(calls), self.names()), (3, []))

    def test_what_the_helper_said_is_shown(self):
        self.make("go1-a")

        def helper(home, run):
            raise live.CleanFailed("exit status 1: go1-a: io: no space left")

        self.assertEqual(self.sweep(helper), [
            f"cleaning {self.home} failed: exit status 1: go1-a: io: no space left",
            f"left behind: {self.home / 'sandboxes/go1-a'}"])
        self.assertEqual(self.names(), ["go1-a"], "a listed sandbox still runs: its folder stays")

    def test_cut_off_snapshots_and_volumes_go_after_the_sandboxes(self):
        for kind in ("snapshots", "volumes"):
            self.make("go1-cut", "go1x-cut", kind=kind)
        seen = []

        def only_boxes(home, run):
            seen.append(self.names("snapshots"))
            for path in (home / "sandboxes").glob("go1-*"):
                shutil.rmtree(path)

        self.make("go1-a")
        self.assertEqual(self.sweep(only_boxes, seconds=10), [])
        self.assertEqual(seen, [["go1-cut", "go1x-cut"]])
        self.assertEqual((self.names("snapshots"), self.names("volumes")), (["go1x-cut"], ["go1x-cut"]))

        self.make("go1-a")
        self.make("go1-cut", kind="volumes")
        self.assertEqual(len(self.sweep(lambda home, run: None)), 2)
        self.assertEqual(self.names("volumes"), ["go1-cut", "go1x-cut"], "a sandbox may still use it")

    def remover(self, script, seconds):
        (self.home / "python/tests").mkdir(parents=True)
        return live.remover(self.home, dict(os.environ), self.home, script, seconds)

    def test_a_failed_removal_says_why(self):
        with self.assertRaisesRegex(live.CleanFailed, "^exit status 1: the reason$"):
            self.remover("import sys; sys.exit('the reason')", 30)(self.home, self.RUN)

    @unittest.skipIf(os.name == "nt", "looks at a process id")
    def test_a_removal_that_hangs_is_ended_with_its_helper(self):
        script = ("import subprocess, sys, time; p = subprocess.Popen(['sleep', '100'], stdout=subprocess.DEVNULL); "
                  "print('helper', p.pid, flush=True); time.sleep(100)")
        with self.assertRaisesRegex(live.CleanFailed, r"no end after 2 s: helper \d+") as raised:
            self.remover(script, 2)(self.home, self.RUN)
        self.assertTrue(ended(int(str(raised.exception).split()[-1])))


def ended(pid):
    for _ in range(50):
        try:
            os.kill(pid, 0)
        except ProcessLookupError:
            return True
        time.sleep(0.1)
    return False


@unittest.skipIf(os.name == "nt", "the programs are shell scripts")
class Ends(unittest.TestCase):
    """run() with programs of the test in place of a language's."""

    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.tmp = Path(tmp.name)
        for name in ("sdk/go", "homes", "home/sandboxes", "temp"):
            (self.tmp / name).mkdir(parents=True)
        self.swept = []

    def end(self, script, minutes=1):
        def sweep(home, run, remove):
            self.swept.append((home.name, run))
            return []
        env = {**os.environ, "NANOSB_HOME": str(self.tmp / "home")}
        with mock.patch.object(live, "missing_tools", lambda language: []), \
                mock.patch.object(live, "command", lambda language, files, own_temp: ["sh", "-c", script]), \
                mock.patch.object(live.tempfile, "gettempdir", lambda: str(self.tmp / "temp")), \
                mock.patch.object(live, "sweep", sweep):
            return live.run("go", self.tmp / "sdk", env, self.tmp / "homes", "5a", minutes)

    def test_a_passed_language_is_not_swept(self):
        passed, _, said = self.end('echo "$NANOSB_LIVE_RUN $NANOSB_LIVE_HOME"')
        self.assertTrue(passed)
        self.assertEqual(said.splitlines()[0], f"go5a {self.tmp}/homes/go")
        self.assertEqual(self.swept, [])

    def test_the_helpers_log_is_shown_after_a_failure(self):
        write = 'echo "helper says $((6 * 7))" >> "$NANOSB_HELPER_LOG" || exit 0; '
        self.assertNotIn("helper says 42", self.end(write + "exit 0")[2])
        shutil.rmtree(self.tmp / "homes/go", ignore_errors=True)
        self.assertIn("helper says 42", self.end(write + "kill -9 $$")[2])

    def test_both_homes_are_swept_however_it_ends(self):
        for script, minutes, ended in (("exit 3", 1, "exit status 3"), ("kill -9 $$", 1, "exit status -9"),
                                       ("sleep 100", 0.005, "stopped after")):
            with self.subTest(script):
                self.swept.clear()
                shutil.rmtree(self.tmp / "homes/go", ignore_errors=True)
                passed, _, said = self.end(script, minutes)
                self.assertFalse(passed)
                self.assertIn(ended, said)
                self.assertEqual(self.swept, [("home", "go5a"), ("go", "go5a")])

    def test_what_a_killed_program_started_is_ended(self):
        _, _, said = self.end("sleep 100 & echo $!; kill -9 $$")
        self.assertTrue(ended(int(said.split()[0])))

    def test_a_machine_without_ps_is_swept_and_shows_the_output(self):
        run = live.subprocess.run

        def no_ps(cmd, **options):
            if cmd[0] == "ps":
                raise FileNotFoundError(2, "No such file or directory", "ps")
            return run(cmd, **options)
        with mock.patch.object(live.subprocess, "run", no_ps):
            passed, _, said = self.end("sleep 100 & echo $!; exit 3")
        self.assertFalse(passed)
        self.assertTrue(ended(int(said.split()[0])))
        self.assertIn("exit status 3", said)
        self.assertRegex(said, "what left its process group may still run: .*'ps'")
        self.assertEqual(self.swept, [("home", "go5a"), ("go", "go5a")])

    def test_a_program_that_left_the_group_is_found_by_the_runs_mark(self):
        """As Gradle's build process does. One with another run's mark stays."""
        detached = f"{sys.executable} -c 'import os, time; os.setsid(); time.sleep(100)'"
        _, _, said = self.end(f'{detached} /x/nsb-go5a-gradle & a=$!; {detached} /x/nsb-go5ax-gradle & '
                              "echo $a $!; sleep 1; kill -9 $$")
        ours, other = (int(pid) for pid in said.split()[:2])
        self.addCleanup(os.kill, other, signal.SIGKILL)
        self.assertTrue(ended(ours))
        os.kill(other, 0)


if __name__ == "__main__":
    unittest.main()
