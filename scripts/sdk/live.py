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

It runs the files that scripts/ci/live-suites.tsv lists for a language on this
system, from a copy of sdk/, so that nothing is built in the repository and an
SDK finds no helper there. For the first use of each SDK it packs the runtime
bundle and serves it on 127.0.0.1, laid out as a release.

Exit status: 0 when every language passed. A language whose toolchain is
missing has failed.
"""
import argparse
import functools
import http.server
import json
import os
import re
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
    "python": [],  # the Python that runs this
    "typescript": [("node", "--version")],
    "go": [("go", "version")],
    "ruby": [("ruby", "--version")],
    "java": [("java", "-version"), ("mvn", "--version")],
    "kotlin": [("java", "-version")],  # gradlew fetches Gradle
    "dotnet": [("dotnet", "--version")],
}
# The names of the sandboxes the tests make: these and the process id.
PREFIX = {"python": "py", "typescript": "ts", "go": "go", "ruby": "rb", "java": "(?:java|jv)",
          "kotlin": "kt", "dotnet": "net"}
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


def missing_steps(root, language):
    """The steps of the live corpus this SDK has no method for."""
    ops = json.loads((root / "sdk/conformance/live-methods.json").read_text("utf-8"))["ops"]
    return [op for op, entry in ops.items() if language in entry.get("missing", [])]


def missing_tools(language, which=shutil.which):
    return [tool for tool, _ in TOOLS[language] if not which(tool)]


def command(language, files, windows=WINDOWS, which=shutil.which):
    """The command that runs these files, in sdk/<language>."""
    names = [Path(f).stem for f in files]
    if language == "python":
        return [sys.executable, "-m", "unittest", "-v", *files]
    if language == "typescript":
        return [which("node"), "--test", "--test-concurrency=1", "--test-reporter=spec", *files]
    if language == "go":
        folders = sorted({"./" + Path(f).parent.as_posix() for f in files})
        return [which("go"), "test", "-count=1", "-timeout=15m", "-v", *folders]
    if language == "ruby":
        return [which("ruby"), "-e", "ARGV.shift(ARGV.index('--')).each { |f| require File.expand_path(f) }",
                *files, "--", "-v"]
    if language == "java":
        return [which("mvn"), "-B", "-ntp", "test", "-Dtest=" + ",".join(names)]
    if language == "kotlin":
        gradlew = "gradlew.bat" if windows else "./gradlew"
        return [gradlew, "--no-daemon", "--console=plain", "-q", "e2e"]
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


def stop(process):
    """End a program and everything it started."""
    if WINDOWS:
        subprocess.run(["taskkill", "/T", "/F", "/PID", str(process.pid)], capture_output=True)
    else:
        try:
            os.killpg(process.pid, signal.SIGKILL)
        except ProcessLookupError:
            pass
    process.wait()


def sweep(sdk, env, language):
    """Remove the sandboxes of tests that were killed before they could."""
    code = (
        "import re, sys; import live\n"
        "h = live.Helper()\n"
        "try:\n"
        "    for s in live.SandboxClient.connect(h.socket).list(True):\n"
        "        if re.match(sys.argv[1], s['name']): live.clean_up(h.socket, s['name'])\n"
        "finally: h.close()\n"
    )
    pattern = rf"^{PREFIX[language]}(?:smoke)?\d+(?:-|$)"
    boxes = Path(env["NANOSB_HOME"]) / "sandboxes"
    for _ in range(2):
        subprocess.run([sys.executable, "-c", code, pattern], cwd=sdk / "python/tests", env=env, timeout=120)
        left = [b for b in boxes.glob("*") if re.match(pattern, b.name)]
        if not left:
            return
        time.sleep(3)  # one whose create was cut off is not listed: it may still be starting
    for box in left:
        if not (box / "state.json").exists():
            shutil.rmtree(box, ignore_errors=True)


def run(language, sdk, env, minutes):
    """Run one language; (passed, seconds, what it printed)."""
    began = time.monotonic()
    tools = missing_tools(language)
    if tools:
        return False, 0.0, f"{language}: not on the PATH: {', '.join(tools)}\n"
    files = listed_files(ROOT, language, PLATFORM)
    if not files:
        return False, 0.0, f"{language}: live-suites.tsv lists no file for {PLATFORM}\n"
    cmd = command(language, files)
    with tempfile.TemporaryFile() as out:
        process = subprocess.Popen(cmd, cwd=sdk / language, env=env, stdin=subprocess.DEVNULL, stdout=out,
                                   stderr=subprocess.STDOUT, start_new_session=not WINDOWS,
                                   shell=WINDOWS and cmd[0].endswith(".bat"))
        while process.poll() is None:
            if CANCELLED.wait(0.2) or time.monotonic() - began > minutes * 60:
                break
        if process.poll() is None:
            stop(process)
            sweep(sdk, env, language)
            status = f"none: stopped after {(time.monotonic() - began) / 60:.1f} minutes"
        else:
            status = str(process.returncode)
        out.seek(0)
        said = out.read().decode("utf-8", "replace")
    return status == "0", time.monotonic() - began, f"{said}\n{' '.join(cmd)}\nexit status {status}\n"


def main():
    parser = argparse.ArgumentParser(description="Start the live tests of the language SDKs.")
    parser.add_argument("languages", nargs="*", metavar="language", help=f"default: all ({' '.join(LANGUAGES)})")
    parser.add_argument("--helper", default=os.environ.get("NANOSB_RUNTIME_BIN"))
    parser.add_argument("--home", default=os.environ.get("NANOSB_HOME"))
    parser.add_argument("--image", default=os.environ.get("NANOSB_TEST_IMAGE") or "library/alpine:latest")
    parser.add_argument("--jobs", type=int, default=3, help="languages at the same time (default 3)")
    parser.add_argument("--minutes", type=int, default=15, help="limit for one language, with its build (default 15)")
    parser.add_argument("--tools", action="store_true", help="only look for the toolchains")
    args = parser.parse_args()
    sys.stdout.reconfigure(errors="replace")  # the tests print more than a Windows console knows
    languages = args.languages or list(LANGUAGES)
    unknown = set(languages) - set(LANGUAGES)
    if unknown:
        parser.error(f"no such language: {', '.join(sorted(unknown))}")

    if args.tools:
        for language in languages:
            for tool, ask in TOOLS[language]:
                path = shutil.which(tool)
                said = subprocess.run([path, ask], capture_output=True, text=True) if path else None
                version = (said.stdout or said.stderr).strip().splitlines()[0] if said else "MISSING"
                print(f"{language}: {tool}: {version}")
        return 1 if any(missing_tools(language) for language in languages) else 0

    if not args.helper or not Path(args.helper).is_file():
        parser.error(f"no helper: NANOSB_RUNTIME_BIN or --helper is {args.helper!r}")
    if not args.home or not Path(args.home).is_dir():
        parser.error(f"no folder with the runtime's files: NANOSB_HOME or --home is {args.home!r}")
    helper, home = Path(args.helper).resolve(), Path(args.home).resolve()

    signal.signal(signal.SIGTERM, lambda *_: sys.exit(143))
    with tempfile.TemporaryDirectory(prefix="nsb-sdk-", ignore_cleanup_errors=True) as tmp:
        work = Path(tmp).resolve()
        sdk, served = work / "sdk", work / "release"
        shutil.copytree(ROOT / "sdk", sdk, ignore=shutil.ignore_patterns(*BUILD_FOLDERS))
        build_bundle(helper, home, served)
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
            results = {}
            with ThreadPoolExecutor(max(1, args.jobs)) as pool:
                started = {lang: pool.submit(run, lang, sdk, env, args.minutes) for lang in languages}
                try:
                    for language, result in started.items():
                        passed, seconds, said = results[language] = result.result()
                        print(f"===== {language}\n{said}", flush=True)
                except BaseException:
                    CANCELLED.set()
                    pool.shutdown(cancel_futures=True)
                    raise
            server.shutdown()
    for language, (passed, seconds, _) in results.items():
        missing = missing_steps(ROOT, language)
        note = f"; cases left out, as the SDK has no {', '.join(missing)}" if missing else ""
        print(f"{'PASS' if passed else 'FAIL'} {language} ({seconds:.0f} s){note}")
    return 0 if all(passed for passed, _, _ in results.values()) else 1


if __name__ == "__main__":
    sys.exit(main())
