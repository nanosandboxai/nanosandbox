#!/usr/bin/env python3
"""Start the live tests of the seven language SDKs: a real helper and real
sandboxes (docs/ci.md, "The SDKs' live tests"). It only starts things; what is
tested is in sdk/<language> and sdk/conformance/live.

    python3 scripts/sdk/live.py                      # all languages
    python3 scripts/sdk/live.py python go            # some
    python3 scripts/sdk/live.py --tools              # only look for the toolchains

From the environment, or the option of the same meaning:

    NANOSB_RUNTIME_BIN (--helper)   the nanosb-runtime to test (macOS: signed)
    NANOSB_HOME        (--home)     a folder with what it needs: bin/gvproxy,
                                    libs/libkrunfw*, guest-bin/exec-agent; on
                                    Windows the support files are in
                                    NANOSB_DEPS_DIR or <home>\\bin
    NANOSB_TEST_IMAGE  (--image)    a small image with a shell (Alpine)

The user's own ~/.nanosandbox is refused as NANOSB_HOME, except with
--real-home.

It runs the files that scripts/ci/live-suites.tsv lists for a language on this
system, from a copy of sdk/, so that nothing is built in the repository and an
SDK finds no helper there. For the first use of each SDK it packs the runtime
bundle and serves it on 127.0.0.1, laid out as a release.

Every run has a random id, which is part of the name of everything it makes.
After a language that did not pass, however it ended, what is left with exactly
that id is removed, in NANOSB_HOME and in the home of the first use.

Exit status: 0 when every language passed. A language whose toolchain is
missing has failed.
"""
import argparse
import contextlib
import functools
import http.server
import json
import os
import secrets
import shutil
import signal
import subprocess
import sys
import tempfile
import threading
import time
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
WINDOWS = os.name == "nt"
PLATFORM = {"win32": "windows", "darwin": "macos"}.get(sys.platform, "linux")
LANGUAGES = ("python", "typescript", "go", "ruby", "java", "kotlin", "dotnet")
# What each language needs on the PATH, and how to ask for its version. The
# versions the machines need: docs/ci.md.
TOOLS = {
    "python": [],  # the Python that runs this, see this_python()
    "typescript": [("node", "--version")],
    "go": [("go", "version")],
    "ruby": [("ruby", "--version")],
    "java": [("java", "-version"), ("mvn", "--version")],
    "kotlin": [("java", "-version")],  # gradlew fetches Gradle
    "dotnet": [("dotnet", "--version")],
}
# A language's run is this and the id of the whole run. Short: the sockets of a
# sandbox are below its name.
CODE = {"python": "py", "typescript": "ts", "go": "go", "ruby": "rb", "java": "jv", "kotlin": "kt",
        "dotnet": "cs"}
BUILD_FOLDERS = ("bin", "obj", "target", "build", "TestResults", "node_modules", ".gradle", ".kotlin",
                 "__pycache__")
CANCELLED = threading.Event()  # set when this script is told to end


def listed_files(root, language, platform):
    """The live test files of a language, relative to sdk/<language>."""
    folder, files = f"sdk/{language}/", []
    for line in (root / "scripts/ci/live-suites.tsv").read_text("utf-8").splitlines():
        cols = line.split("\t")
        if not line.startswith("#") and len(cols) >= 3 and cols[0].startswith(folder):
            if cols[1] == "sdk" and platform in cols[2].split(","):
                files.append(cols[0][len(folder):])
    return files


def missing_methods(root, language):
    """The methods of the live corpus that this SDK does not have."""
    ops = json.loads((root / "sdk/conformance/live-methods.json").read_text("utf-8"))["ops"]
    return sorted({entry["method"] for entry in ops.values() if language in entry.get("missing", [])})


def ask_tool(tool, question, which=shutil.which):
    """(its version, None), or (None, what is wrong with it)."""
    path = which(tool)
    if not path:
        return None, f"{tool} is not on the PATH"
    try:
        said = subprocess.run([path, question], capture_output=True, text=True, errors="replace", timeout=60)
    except (OSError, subprocess.TimeoutExpired) as err:
        return None, f"{tool} does not run: {err}"
    line = next(iter((said.stdout.strip() or said.stderr.strip()).splitlines()), "")
    if said.returncode:
        return None, f"{tool} does not run (exit status {said.returncode}): {line}"
    return line, None


def this_python(version=sys.version_info):
    """As ask_tool(), of the Python that runs this and the SDK's tests. macOS'
    own is 3.9: nothing newer may be used here."""
    said = "Python " + ".".join(map(str, version[:3]))
    if tuple(version[:2]) < (3, 9):
        return None, f"{said} ({sys.executable}) is too old: 3.9 or newer is needed"
    return said, None


def ask_tools(language, which=shutil.which):
    if language == "python":
        return [this_python()]
    return [ask_tool(tool, question, which) for tool, question in TOOLS[language]]


def missing_tools(language, which=shutil.which):
    """What keeps this language from running here; empty when nothing does."""
    return [problem for _, problem in ask_tools(language, which) if problem]


@contextlib.contextmanager
def work_folder():
    """A temporary folder. What of it can't be removed is no failure of the run."""
    folder = tempfile.mkdtemp(prefix="nsb-sdk-")
    try:
        yield folder
    finally:
        shutil.rmtree(folder, ignore_errors=True)


def command(language, files, own_temp=Path("/tmp/nsb"), windows=WINDOWS, which=shutil.which):
    """The command that runs these files, in sdk/<language>. `own_temp` is for a
    program that has to be found later, see mark()."""
    names = [Path(f).stem for f in files]
    if language == "python":
        return [sys.executable, "-m", "unittest", "-v", *files]
    if language == "typescript":
        return [which("node"), "--test", "--test-concurrency=1", "--test-reporter=spec", *files]
    if language == "go":
        folders = sorted({"./" + Path(f).parent.as_posix() for f in files})
        return [which("go"), "test", "-count=1", "-timeout=15m", "-v", *folders]
    if language == "ruby":
        # What is left in ARGV is Minitest's.
        return [which("ruby"), "-e", f"ARGV.shift({len(files)}).each {{ |f| require File.expand_path(f) }}",
                *files, "-v"]
    if language == "java":
        return [which("mvn"), "-B", "-ntp", "test", "-Dtest=" + ",".join(names)]
    if language == "kotlin":
        gradlew = "gradlew.bat" if windows else "./gradlew"
        # In process, or the Kotlin compiler leaves a daemon of its own. Gradle
        # does its work in a second process that leaves the wrapper's group. Of
        # the properties here it gets this one as an argument that can be seen.
        temp = f"-Djava.io.tmpdir={own_temp.as_posix()}"
        if " " in temp:
            temp = f'"{temp}"'
        return [gradlew, "--no-daemon", f"-Dorg.gradle.jvmargs=-Xmx1g {temp}", "-Pkotlin.compiler.execution.strategy=in-process",
                "--console=plain", "-q", "e2e"]
    return [which("dotnet"), "test", "--filter", "|".join(names), "--logger", "console;verbosity=detailed",
            "--", "RunConfiguration.TreatNoTestsAsError=true"]


def build_bundle(helper, home, out):
    """The runtime bundle of this system from the helper that is tested."""
    version = (ROOT / "VERSION").read_text().strip()
    folder = out / f"v{version}"
    folder.mkdir(parents=True)
    # A copy: the script signs the helper on macOS.
    own = Path(shutil.copy2(helper, out / Path(helper).name))
    if WINDOWS:
        deps = Path(os.environ.get("NANOSB_DEPS_DIR") or home / "bin")
        agents = [Path(os.environ.get("NANOSB_GUEST_BIN_DIR") or home / "guest-bin"), deps, home / "bin"]
        agent = next((a / "exec-agent" for a in agents if (a / "exec-agent").is_file()), agents[0] / "exec-agent")
        shell = shutil.which("pwsh") or "powershell"
        cmd = [shell, "-NoProfile", "-ExecutionPolicy", "Bypass", "-File",
               str(ROOT / "scripts/sdk/build-runtime-bundle.ps1"), "-Version", version, "-Helper", str(own),
               "-DepsDir", str(deps), "-ExecAgent", str(agent), "-Out", str(folder)]
        env = os.environ.copy()
    else:
        cmd = ["bash", str(ROOT / "scripts/sdk/build-runtime-bundle.sh"), version, "--out", str(folder)]
        env = {**os.environ, "NANOSB_RUNTIME_BIN": str(own), "NANOSB_SRC_HOME": str(home)}
    subprocess.run(cmd, check=True, env=env, stdout=subprocess.DEVNULL)
    own.unlink()


class Quiet(http.server.SimpleHTTPRequestHandler):
    def log_message(self, *args):
        pass


def stop(process, temp, run_name):
    """End a program and what it started and left behind. Returns what could not
    be done, one line each."""
    problems = []
    if WINDOWS:
        subprocess.run(["taskkill", "/T", "/F", "/PID", str(process.pid)], capture_output=True)
        # The helpers of a program that has already ended have no parent to be
        # found by, but their socket is in its temporary folder.
        script = ("Get-CimInstance Win32_Process | Where-Object { $_.CommandLine -and "
                  "($_.CommandLine.Contains($env:NSB_TEMP) -or $_.CommandLine.Contains($env:NSB_MARK)) } | "
                  "ForEach-Object { Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue }")
        subprocess.run(["powershell", "-NoProfile", "-Command", script], capture_output=True,
                       env={**os.environ, "NSB_TEMP": str(temp), "NSB_MARK": mark(run_name)})
    else:
        end_group(process.pid)
        try:
            for _ in range(5):
                groups = marked_groups(run_name)
                if not groups:
                    break
                for group in groups:
                    end_group(group)
                time.sleep(0.2)
        except OSError as err:  # no `ps`, as in a slim image
            problems.append(f"what left its process group may still run: {err}")
    process.wait()
    return problems


def end_group(group):
    try:
        os.killpg(group, signal.SIGKILL)
    except OSError:
        pass  # nothing is left of it


def mark(run_name):
    """The name of a temporary folder of this run, by which a process that has it
    among its arguments is found after it detached itself."""
    return f"nsb-{run_name}-gradle"


def marked_groups(run_name):
    """The process groups with a program that carries this run's mark: Gradle
    starts its build in a process of its own that leaves the wrapper's group."""
    said = subprocess.run(["ps", "-axww", "-o", "pgid=,args="], capture_output=True, text=True, errors="replace")
    rows = (line.split(None, 1) for line in said.stdout.splitlines())
    return {int(row[0]) for row in rows if len(row) == 2 and mark(run_name) in row[1]} - {os.getpgrp()}


def of_run(name, run):
    """Whether a sandbox, volume, snapshot is of this run: exactly its id."""
    return name == run or name.startswith(run + "-")


def left_of(home, run):
    return [path for kind in ("sandboxes", "snapshots", "volumes")
            for path in sorted((home / kind).glob("*")) if of_run(path.name, run)]


class CleanFailed(Exception):
    """What the helper said to a clean-up."""


def sweep(home, run, remove, seconds=60, grace=5, pause=1):
    """Remove what a run left in a home: `remove(home, run)` asks the helper to.
    A refusal can be over a moment later, so it goes on until nothing is left or
    `seconds` have passed. Returns what went wrong, one line each."""
    began, error = time.monotonic(), None
    while left_of(home, run):
        try:
            remove(home, run)
        except (OSError, CleanFailed) as err:
            error = err
        waited = time.monotonic() - began
        boxes = [path for path in left_of(home, run) if path.parent.name == "sandboxes"]
        for box in boxes:
            # The helper does not list one whose create was cut off. It may
            # still be starting: it says so in its state file at once.
            if waited > grace and not (box / "state.json").exists():
                shutil.rmtree(box, ignore_errors=True)
        if not boxes:
            # Nothing writes to them now; one that was cut off is not listed.
            for path in left_of(home, run):
                shutil.rmtree(path, ignore_errors=True)
        if not left_of(home, run):
            return []
        if waited > seconds:
            break
        time.sleep(pause)
    left = left_of(home, run)
    return ([f"cleaning {home} failed: {error}"] if left and error else []) + [f"left behind: {p}" for p in left]


# Through the Python SDK; the volumes without a sandbox, which it has no method for.
REMOVE = """
import sys, live
helper, run, problems = live.Helper(), sys.argv[1], []
def volumes():
    client = live.SandboxClient.connect(helper.socket)
    for volume in client._call({"type": "volume_list"})["volumes"]:
        if live.of_run(volume["name"], run):
            client._call({"type": "volume_remove", "volume": volume["name"]})
try:
    for step in (lambda: live.clean_up(helper.socket, run), lambda: live.limited("volumes", 30, volumes)):
        try:
            step()
        except Exception as err:
            problems.append(str(err))
finally:
    helper.close()
sys.exit("; ".join(problems) or 0)
"""


def remover(sdk, env, temp, script=REMOVE, seconds=150):
    """The `remove` of sweep(). Its limit is longer than those in the script
    together: past it the script is ended, with the helper it started."""
    def remove(home, run):
        with tempfile.TemporaryFile() as out:
            process = subprocess.Popen(
                [sys.executable, "-c", script, run], cwd=sdk / "python/tests", stdin=subprocess.DEVNULL,
                stdout=out, stderr=subprocess.STDOUT, start_new_session=not WINDOWS,
                env={**env, "NANOSB_HOME": str(home)})
            try:
                process.wait(seconds)
                ended = "" if process.returncode == 0 else f"exit status {process.returncode}"
            except subprocess.TimeoutExpired:
                ended = f"no end after {seconds} s"
            if ended:
                stop(process, temp, run)
                out.seek(0)
                raise CleanFailed(f"{ended}: {out.read().decode('utf-8', 'replace').strip()[-2000:]}")
    return remove


def is_real_home(home, user=None):
    """Whether this is the runtime folder of the user who runs this."""
    real = (user or Path.home()) / ".nanosandbox"
    return real.exists() and os.path.samefile(home, real)


def run(language, sdk, env, homes, run_id, minutes):
    """Run one language; (passed, seconds, what it printed)."""
    began = time.monotonic()
    tools = missing_tools(language)
    if tools:
        return False, 0.0, f"{language}: {'; '.join(tools)}\n"
    files = listed_files(ROOT, language, PLATFORM)
    if not files:
        return False, 0.0, f"{language}: live-suites.tsv lists no file for {PLATFORM}\n"
    name, first_home = CODE[language] + run_id, homes / CODE[language]
    first_home.mkdir()
    temp = Path(tempfile.gettempdir())
    # Most SDKs throw the output of the helper they start away: it writes this.
    log = sdk.parent / f"{CODE[language]}-helper.log"
    env = {**env, "NANOSB_LIVE_RUN": name, "NANOSB_LIVE_HOME": str(first_home), "NANOSB_HELPER_LOG": str(log)}
    if WINDOWS:  # one of its own, see stop()
        temp = sdk.parent / "temp" / CODE[language]
        temp.mkdir(parents=True)
        env.update(TEMP=str(temp), TMP=str(temp))
    own_temp = temp / mark(name)
    own_temp.mkdir()
    cmd = command(language, files, own_temp)
    with tempfile.TemporaryFile() as out:
        process = subprocess.Popen(cmd, cwd=sdk / language, env=env, stdin=subprocess.DEVNULL, stdout=out,
                                   stderr=subprocess.STDOUT, start_new_session=not WINDOWS,
                                   shell=WINDOWS and cmd[0].endswith(".bat"))
        while process.poll() is None:
            if CANCELLED.wait(0.2) or time.monotonic() - began > minutes * 60:
                break
        status = process.returncode
        ended = f"exit status {status}"
        if status is None:
            ended = f"stopped after {(time.monotonic() - began) / 60:.1f} minutes"
        if status != 0:
            for problem in stop(process, temp, name):
                ended += f"\n{problem}"
            for home in (Path(env["NANOSB_HOME"]), first_home):
                for problem in sweep(home, name, remover(sdk, env, temp)):
                    ended += f"\n{problem}"
        for folder in temp.glob(f"nsb-{name}-*"):
            shutil.rmtree(folder, ignore_errors=True)
        if not left_of(first_home, name):
            shutil.rmtree(first_home, ignore_errors=True)
        out.seek(0)
        said = out.read().decode("utf-8", "replace")
        if status != 0 and log.exists():
            said += f"\n----- the helper's log\n{log.read_text('utf-8', 'replace')}"
    return status == 0, time.monotonic() - began, f"{said}\n{' '.join(cmd)}\n{ended}\n"


def wait_for(future):
    """Its result. In steps: on Windows a wait without a limit takes no Ctrl-C."""
    while not future.done():
        time.sleep(0.2)
    return future.result()


def outcome(future):
    """What run() returned, or why it returned nothing."""
    if future.cancelled():
        return False, 0.0, "not started\n"
    if future.exception():
        return False, 0.0, f"live.py failed: {future.exception()!r}\n"
    return future.result()


def main():
    parser = argparse.ArgumentParser(description="Start the live tests of the language SDKs.")
    parser.add_argument("languages", nargs="*", metavar="language", help=f"default: all ({' '.join(LANGUAGES)})")
    parser.add_argument("--helper", default=os.environ.get("NANOSB_RUNTIME_BIN"))
    parser.add_argument("--home", default=os.environ.get("NANOSB_HOME"))
    parser.add_argument("--image", default=os.environ.get("NANOSB_TEST_IMAGE") or "library/alpine:latest")
    parser.add_argument("--jobs", type=int, default=3, help="languages at the same time (default 3)")
    parser.add_argument("--minutes", type=int, default=15, help="limit for one language, with its build (default 15)")
    parser.add_argument("--real-home", action="store_true", help="allow the user's own ~/.nanosandbox as --home")
    parser.add_argument("--tools", action="store_true", help="only look for the toolchains")
    args = parser.parse_args()
    sys.stdout.reconfigure(errors="replace")  # the tests print more than a Windows console knows
    languages = list(dict.fromkeys(args.languages or LANGUAGES))
    unknown = set(languages) - set(LANGUAGES)
    if unknown:
        parser.error(f"no such language: {', '.join(sorted(unknown))}")

    if args.tools:
        found = []
        for language in languages:
            for version, problem in ask_tools(language):
                found.append(problem is None)
                print(f"{language}: {version if problem is None else 'MISSING: ' + problem}")
        return 0 if all(found) else 1

    if not args.helper or not Path(args.helper).is_file():
        parser.error(f"no helper: NANOSB_RUNTIME_BIN or --helper is {args.helper!r}")
    if not args.home or not Path(args.home).is_dir():
        parser.error(f"no folder with the runtime's files: NANOSB_HOME or --home is {args.home!r}")
    helper, home = Path(args.helper).resolve(), Path(args.home).resolve()
    if is_real_home(home) and not args.real_home:
        parser.error(f"{home} is your own: use another folder as NANOSB_HOME, or --real-home")
    run_id = secrets.token_hex(4)
    print(f"run {run_id}", flush=True)

    signal.signal(signal.SIGTERM, lambda *_: sys.exit(143))
    with work_folder() as tmp:
        work = Path(tmp).resolve()
        sdk, served = work / "sdk", work / "release"
        shutil.copytree(ROOT / "sdk", sdk, ignore=shutil.ignore_patterns(*BUILD_FOLDERS))
        build_bundle(helper, home, served)
        # The homes of the first uses: in a folder with a short path.
        homes = Path(tempfile.mkdtemp(prefix="nsb-"))
        handler = functools.partial(Quiet, directory=str(served))
        with http.server.ThreadingHTTPServer(("127.0.0.1", 0), handler) as server:
            threading.Thread(target=server.serve_forever, daemon=True).start()
            env = {
                **os.environ,
                "NANOSB_E2E": "1",
                "NANOSB_RUNTIME_BIN": str(helper),
                "NANOSB_HOME": str(home),
                "NANOSB_TEST_IMAGE": args.image,
                "NANOSB_LIVE_BUNDLE_URL": f"http://127.0.0.1:{server.server_port}",
                "PYTHONDONTWRITEBYTECODE": "1",
                "PYTHONUTF8": "1",
            }
            results, cancelled = {}, None
            with ThreadPoolExecutor(max(1, args.jobs)) as pool:
                started = {language: pool.submit(run, language, sdk, env, homes, run_id, args.minutes)
                           for language in languages}
                for language, future in started.items():
                    try:
                        if not cancelled:
                            wait_for(future)
                    except (KeyboardInterrupt, SystemExit) as err:
                        cancelled = err
                        CANCELLED.set()
                        pool.shutdown(cancel_futures=True)
                    except Exception:
                        pass  # shown below
                    results[language] = outcome(future)
                    print(f"===== {language}\n{results[language][2]}", flush=True)
            server.shutdown()
    if not any(homes.iterdir()):
        homes.rmdir()  # else a sandbox still runs from it, and its language says so
    for language, (passed, seconds, _) in results.items():
        missing = missing_methods(ROOT, language)
        note = f"; cases left out, as the SDK has no {', '.join(missing)}" if missing else ""
        print(f"{'PASS' if passed else 'FAIL'} {language} ({seconds:.0f} s){note}")
    if cancelled:
        return getattr(cancelled, "code", 130)
    return 0 if all(passed for passed, _, _ in results.values()) else 1


if __name__ == "__main__":
    sys.exit(main())
