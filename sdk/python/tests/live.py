"""Runs the shared live corpus (sdk/conformance/live/*.json) through the Python
SDK, against a real helper and real sandboxes. The format of a case and the
meaning of its steps: sdk/conformance/README.md, "The live corpus"."""

from __future__ import annotations

import hashlib
import json
import os
import secrets
import shutil
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path
from typing import Any, Callable, Dict, List, Optional

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

from nanosandbox import NanosbError, SandboxClient  # noqa: E402
from nanosandbox.runtime import find_runtime_bin, nanosb_home, serve_command  # noqa: E402

LANGUAGE = "python"
ENABLED = os.environ.get("NANOSB_E2E") == "1"
WHY_NOT = "a live test: set NANOSB_E2E=1 to run it (docs/ci.md)"
IMAGE = os.environ.get("NANOSB_TEST_IMAGE") or "library/alpine:latest"
CONFORMANCE = Path(__file__).resolve().parents[2] / "conformance"
# Part of every name the tests give: scripts/sdk/live.py removes what is left by it.
RUN = os.environ.get("NANOSB_LIVE_RUN") or "py" + secrets.token_hex(4)
LIMIT = 60.0  # seconds for a step
CREATE_LIMIT = 180.0  # the first one pulls the image


def helper_bin() -> str:
    """The helper to test. One that is asked for and missing is a failure,
    never a reason to take another one, to download one or to skip."""
    asked = os.environ.get("NANOSB_RUNTIME_BIN")
    if asked and not Path(asked).is_file():
        raise AssertionError(f"NANOSB_RUNTIME_BIN={asked}: there is no such helper")
    found = find_runtime_bin()
    if not found:
        raise AssertionError("no nanosb-runtime: set NANOSB_RUNTIME_BIN or NANOSB_HOME")
    return found


def limited(what: str, seconds: float, work: Callable[[], Any]) -> Any:
    """``work()``, or a failure when it takes longer than ``seconds``."""
    task = Task(what, work)
    return task.join(seconds)


class Task:
    """Work in a thread of its own, with the output it has collected so far."""

    def __init__(self, what: str, work: Callable[[], Any]) -> None:
        self.what = what
        self.result: Any = None
        self.error: Optional[BaseException] = None
        self.thread = threading.Thread(target=self._run, args=(work,), daemon=True)
        self.thread.start()

    def _run(self, work: Callable[[], Any]) -> None:
        try:
            self.result = work()
        except BaseException as err:  # noqa: B902 - handed to join
            self.error = err

    def join(self, seconds: float) -> Any:
        self.thread.join(seconds)
        if self.thread.is_alive():
            raise AssertionError(f"no end after {seconds:g} s: {self.what}")
        if self.error is not None:
            raise self.error
        return self.result


def tail(path: Path, lines: int = 40) -> str:
    try:
        return "\n".join(path.read_text("utf-8", "replace").splitlines()[-lines:])
    except OSError as err:
        return f"({err})"


def box_logs(names: List[str]) -> str:
    """What the runtime says about these sandboxes."""
    out = ""
    for name in names:
        folder = Path(nanosb_home()) / "sandboxes" / name
        for file in ("state.json", "logs/supervisor.log"):
            if (folder / file).exists():
                out += f"\n--- {name}/{file}\n{tail(folder / file)}"
    return out


def with_logs(names: List[str], what: str, seconds: float, work: Callable[[], Any]) -> Any:
    """``limited``, whose failure shows what the runtime says about ``names``."""
    try:
        return limited(what, seconds, work)
    except Exception as err:
        raise AssertionError(f"{type(err).__name__}: {err}{box_logs(names)}") from err


def of_run(name: str, run: str) -> bool:
    """Whether a sandbox, volume or snapshot is of this run: exactly its id."""
    return name == run or name.startswith(run + "-")


def clean_up(socket: str, run: str) -> List[str]:
    """Remove every sandbox of ``run``, and its snapshots and volumes. Returns
    the names of the sandboxes."""
    return limited("clean up", LIMIT, lambda: remove_all(SandboxClient.connect(socket), run))


def remove_all(client: Any, run: str) -> List[str]:
    """``clean_up`` on a client. One that can't be removed does not keep the
    others: every failure is reported at the end."""
    problems: List[str] = []

    def attempt(what: str, call: Callable[[], Any]) -> None:
        try:
            call()
        except NanosbError as err:
            problems.append(f"{what}: {err}")

    boxes = [s["name"] for s in client.list(True) if of_run(s["name"], run)]
    for snapshot in client.snapshots():
        if of_run(snapshot["id"], run) or of_run(snapshot["sandbox"], run):
            attempt(snapshot["id"], lambda: client.sandbox(run).snapshot_remove(snapshot["id"]))
    for name in boxes:
        sandbox = client.sandbox(name)
        try:  # a running sandbox answers for the volumes
            for volume in sandbox.volume_list():
                if of_run(volume["name"], run):
                    sandbox.volume_remove(volume["name"])
        except NanosbError:
            pass  # it has ended
        attempt(name, lambda: sandbox.remove(True))
    if problems:
        raise AssertionError("; ".join(problems))
    return boxes


def then_clean_up(work: Callable[[], Any], clean: Callable[[], Any]) -> None:
    """``work()``, then ``clean()`` however that ended. When both fail, both are
    reported."""
    problems = []
    for step, title in ((work, ""), (clean, "the clean-up failed: ")):
        try:
            step()
        except Exception as err:  # noqa: BLE001 - raised below
            problems.append(f"{title}{err}" if isinstance(err, AssertionError) else f"{title}{err!r}")
    if problems:
        raise AssertionError("\n--- ".join(problems))


class Helper:
    """A helper of our own whose output is kept, for the report of a failure
    (`ManagedRuntime` is tested by test_e2e.py and test_first_use.py)."""

    def __init__(self) -> None:
        binary = helper_bin()
        self.dir = Path(tempfile.mkdtemp(prefix=f"nsb-{RUN}-"))
        self.socket = str(self.dir / "helper.sock")
        self.log = self.dir / "helper.log"
        env = {k: v for k, v in os.environ.items() if k != "NANOSB_HELPER_LOG"}  # its log comes here
        with open(self.log, "wb") as log:
            self.proc = subprocess.Popen(
                serve_command(binary, self.socket), stdout=log, stderr=log, env=env
            )
        deadline = time.monotonic() + 30
        while not os.path.exists(self.socket):
            if self.proc.poll() is not None or time.monotonic() > deadline:
                said = tail(self.log)
                self.close()
                raise AssertionError(f"{binary} serves no socket; it said:\n{said}")
            time.sleep(0.05)

    def close(self) -> None:
        if self.proc.poll() is None:
            self.proc.terminate()
            try:
                self.proc.wait(5)
            except subprocess.TimeoutExpired:
                self.proc.kill()
                self.proc.wait(5)
        shutil.rmtree(self.dir, ignore_errors=True)


def data_of(spec: Any) -> bytes:
    if isinstance(spec, str):
        return spec.encode()
    if "repeat" in spec:
        return spec["repeat"].encode() * spec["times"]
    x, out = spec["seed"], bytearray(spec["random"])
    for i in range(len(out)):
        x = (x * 1664525 + 1013904223) & 0xFFFFFFFF
        out[i] = x >> 24
    return bytes(out)


def digest(data: bytes) -> Dict[str, Any]:
    return {"bytes": len(data), "sha256": hashlib.sha256(data).hexdigest()}


def result_of(res: Dict[str, Any], step: Dict[str, Any]) -> Dict[str, Any]:
    out = {key: res[key] for key in ("exit_code", "stdout", "stderr")}
    if step.get("digest"):
        for key in ("stdout", "stderr"):
            out[key] = digest(out[key].encode())
    return out


class Case:
    """One run of one case."""

    def __init__(self, client: SandboxClient, name: str, run: str, folder: Path) -> None:
        self.client = client
        self.steps = steps_of(name)
        self.vars = {"run": run, "image": IMAGE, "tmp": str(folder)}
        self.run_name = run
        self.names: List[str] = []
        self.tasks: Dict[str, Task] = {}
        self.output: Dict[str, str] = {}
        self.session: Any = None
        self.console = ""

    # -- running ----------------------------------------------------------
    def run(self) -> None:
        for number, step in enumerate(self.steps, 1):
            try:
                self.step(step)
            except Exception as err:
                raise AssertionError(
                    f"step {number}, {json.dumps(step, ensure_ascii=False)[:600]}:\n"
                    f"{type(err).__name__}: {err}"
                    f"{box_logs(self.names)}"
                ) from None
        if self.session is not None:
            self.session.close()

    def step(self, step: Dict[str, Any]) -> None:
        limit = step.get("limit", CREATE_LIMIT if step["op"] == "create" else LIMIT)
        if step["op"] == "join":
            self.tasks.pop(step["of"]).join(limit)
        elif "start" in step:
            self.output[step["start"]] = ""
            self.tasks[step["start"]] = Task(step["start"], lambda: self.check(step))
        else:
            limited(step["op"], limit, lambda: self.check(step))

    def check(self, step: Dict[str, Any]) -> None:
        for i in range(step.get("times", 1)):
            now = self.filled(step, {**self.vars, "i": str(i)})
            try:
                got = OPS[now["op"]](self, now)
            except NanosbError as err:
                if err.code != now.get("error"):
                    raise
                continue
            if "error" in now:
                raise AssertionError(f"expected the error {now['error']}, got {got!r}")
            if got != now.get("expect"):
                raise AssertionError(f"expected {now.get('expect')!r}\ngot      {got!r}"[:4000])

    def filled(self, value: Any, names: Dict[str, str]) -> Any:
        if isinstance(value, str):
            for key, text in names.items():
                value = value.replace("${" + key + "}", text)
            return value
        if isinstance(value, dict):
            return {self.filled(k, names): self.filled(v, names) for k, v in value.items()}
        if isinstance(value, list):
            return [self.filled(v, names) for v in value]
        return value

    # -- steps ------------------------------------------------------------
    def box(self, step: Dict[str, Any]) -> Any:
        return self.client.sandbox(step["box"])

    def create(self, step: Dict[str, Any]) -> None:
        if step["box"] not in self.names:
            self.names.append(step["box"])
        spec = {"image": IMAGE, "name": step["box"], "cpus": 1, "memory_mb": 256, "detached": True}
        self.client.create({**spec, **step.get("spec", {})})

    def get(self, step: Dict[str, Any]) -> Dict[str, Any]:
        deadline = time.monotonic() + LIMIT - 5
        info = self.client.get(step["box"])
        while info["state"] != step.get("until", info["state"]) and time.monotonic() < deadline:
            time.sleep(0.05)
            info = self.client.get(step["box"])
        return {
            "name": info["name"],
            "state": info["state"],
            "paused": info.get("paused", False),
            "labels": info["labels"],
        }

    def states(self, sandboxes: List[Dict[str, Any]]) -> Dict[str, str]:
        """Only this run's: other tests may use the same machine."""
        return {s["name"]: s["state"] for s in sandboxes if of_run(s["name"], self.run_name)}

    def ours(self, items: List[Dict[str, Any]], key: str) -> List[str]:
        return sorted(i[key] for i in items if of_run(i[key], self.run_name))

    def wait(self, step: Dict[str, Any]) -> Dict[str, Any]:
        code, _, state = self.box(step).wait(step["timeout"])
        return {"exit_code": code, "state": state}

    def streamed(self, step: Dict[str, Any], call: Callable[[Any], int]) -> Dict[str, Any]:
        got = {"stdout": "", "stderr": ""}

        def on_event(event: Dict[str, Any]) -> None:
            if event["event"] in got:
                got[event["event"]] += event["data"]
                if "start" in step:
                    self.output[step["start"]] += event["data"]

        return result_of({"exit_code": call(on_event), **got}, step)

    def seen(self, step: Dict[str, Any]) -> None:
        deadline = time.monotonic() + LIMIT - 5
        while step["text"] not in self.output[step["of"]]:
            if time.monotonic() > deadline:
                raise AssertionError(f"not seen; so far: {self.output[step['of']]!r}")
            time.sleep(0.02)

    def attach(self, step: Dict[str, Any]) -> None:
        self.session = self.box(step).attach_session()

    def attach_read(self, step: Dict[str, Any]) -> None:
        while step["until"] not in self.console:
            event = self.session.read_events()
            if event is None:
                raise AssertionError(f"the console ended: {self.console!r}")
            self.console += event.get("data", "")

    def attach_end(self, step: Dict[str, Any]) -> None:
        while self.session.read_events() is not None:
            pass

    def fs_read_stream(self, step: Dict[str, Any]) -> Dict[str, Any]:
        chunks: List[bytes] = []
        self.box(step).fs_read_stream(step["path"], step["chunk"], chunks.append)
        return {"chunks": [len(c) for c in chunks], **digest(b"".join(chunks))}

    def fs_read_to_string(self, step: Dict[str, Any]) -> Any:
        text = self.box(step).fs_read_to_string(step["path"])
        return digest(text.encode()) if step.get("digest") else text

    def fs_write(self, step: Dict[str, Any]) -> None:
        data = data_of(step["data"])
        size = step.get("pieces", len(data))
        for at in range(0, len(data), size):
            self.box(step).fs_write(
                step["path"], data[at : at + size], step.get("append", False) or at > 0
            )

    def fs_list(self, step: Dict[str, Any]) -> Dict[str, Any]:
        entries = self.box(step).fs_list(step["path"])
        return {e["name"]: "dir" if e["is_dir"] else e["size"] for e in entries}

    def fs_stat(self, step: Dict[str, Any]) -> Dict[str, Any]:
        stat = self.box(step).fs_stat(step["path"])
        return {"is_dir": stat["is_dir"], "size": stat["size"]}

    @staticmethod
    def lines(lines: List[Dict[str, Any]], step: Dict[str, Any]) -> List[Dict[str, str]]:
        cursors = [line["cursor"] for line in lines]
        if cursors != sorted(set(cursors)):
            raise AssertionError(f"cursors that do not rise: {cursors}")
        return [
            {"source": line["source"], "data": line["data"]}
            for line in lines
            if line["data"].startswith(step["prefix"])
        ]

    def logs_with(self, step: Dict[str, Any]) -> List[Dict[str, str]]:
        cursor = None
        if "after" in step:
            lines = self.box(step).logs_with()
            cursor = next(ln["cursor"] for ln in lines if ln["data"] == step["after"]) + 1
        return self.lines(self.box(step).logs_with(None, cursor, step.get("source")), step)

    def logs_follow(self, step: Dict[str, Any]) -> List[str]:
        got: List[str] = []

        def on_line(line: Dict[str, Any]) -> None:
            if line["data"].startswith(step["prefix"]):
                got.append(line["data"])
                self.output[step["start"]] += line["data"] + "\n"

        self.box(step).logs_follow(on_line)
        return got

    def metrics(self, step: Dict[str, Any]) -> Dict[str, Any]:
        sample = self.box(step).metrics()
        return {key: sample[key] for key in ("cpus", "memory_total_bytes")}

    def volume_create(self, step: Dict[str, Any]) -> None:
        self.vars[step.get("save", "volume")] = self.box(step).volume_create(step["volume"])["dir"]

    def snapshot_restore(self, step: Dict[str, Any]) -> None:
        self.names.append(step["to"])
        self.box(step).snapshot_restore(step["snapshot"], step["to"])


def host_write(case: Case, step: Dict[str, Any]) -> None:
    Path(step["path"]).write_bytes(data_of(step["data"]))


# Every step this SDK can do. One that is not here must be `missing` for this
# language in live-methods.json.
OPS: Dict[str, Callable[[Case, Dict[str, Any]], Any]] = {
    "create": Case.create,
    "state": lambda c, s: c.box(s).state(),
    "get": Case.get,
    "list": lambda c, s: c.states(c.client.list(True)),
    "list_label": lambda c, s: c.states(c.client.list_with_label(s["label"], True)),
    "start": lambda c, s: c.box(s).start(),
    "stop": lambda c, s: c.box(s).stop(s.get("force", False)),
    "restart": lambda c, s: c.box(s).restart(),
    "pause": lambda c, s: c.box(s).pause(),
    "resume": lambda c, s: c.box(s).resume(),
    "kill_with": lambda c, s: c.box(s).kill_with(s["signal"]),
    "wait": Case.wait,
    "wait_until_stopped": lambda c, s: c.box(s).wait_until_stopped(s["timeout"]) and None,
    "remove": lambda c, s: c.box(s).remove(s.get("force", False)),
    "exec": lambda c, s: result_of(c.box(s).exec(s["command"], s["args"]), s),
    "exec_with": lambda c, s: result_of(c.box(s).exec_with(s["request"]), s),
    "shell": lambda c, s: result_of(c.box(s).shell(s["script"]), s),
    "exec_stream": lambda c, s: c.streamed(
        s, lambda on: c.box(s).exec_stream({"command": s["command"], "args": s["args"]}, on)
    ),
    "shell_stream": lambda c, s: c.streamed(s, lambda on: c.box(s).shell_stream(s["script"], on)),
    "seen": Case.seen,
    "attach": Case.attach,
    "attach_input": lambda c, s: c.session.send_input(s["data"].encode()),
    "attach_resize": lambda c, s: c.session.resize(s["cols"], s["rows"]),
    "attach_read": Case.attach_read,
    "attach_end": Case.attach_end,
    "fs_read": lambda c, s: digest(c.box(s).fs_read(s["path"])),
    "fs_read_range": lambda c, s: digest(c.box(s).fs_read_range(s["path"], s["offset"], s["length"])),
    "fs_read_stream": Case.fs_read_stream,
    "fs_read_to_string": Case.fs_read_to_string,
    "fs_write": Case.fs_write,
    "fs_write_stream": lambda c, s: c.box(s).fs_write_stream(s["path"], data_of(s["data"]), s["chunk"]),
    "fs_list": Case.fs_list,
    "fs_stat": Case.fs_stat,
    "fs_exists": lambda c, s: c.box(s).fs_exists(s["path"]),
    "fs_mkdir": lambda c, s: c.box(s).fs_mkdir(s["path"], s["recursive"]),
    "fs_remove": lambda c, s: c.box(s).fs_remove(s["path"]),
    "fs_remove_dir": lambda c, s: c.box(s).fs_remove_dir(s["path"], s["recursive"]),
    "fs_copy": lambda c, s: c.box(s).fs_copy(s["from"], s["to"]),
    "fs_rename": lambda c, s: c.box(s).fs_rename(s["from"], s["to"]),
    "fs_copy_from_host": lambda c, s: c.box(s).fs_copy_from_host(s["host_path"], s["path"]),
    "fs_copy_to_host": lambda c, s: c.box(s).fs_copy_to_host(s["path"], s["host_path"]),
    "host_read": lambda c, s: Path(s["path"]).read_bytes().decode(),
    "host_write": host_write,
    "logs": lambda c, s: c.lines(c.box(s).logs(s["tail"]), s),
    "logs_with": Case.logs_with,
    "logs_follow": Case.logs_follow,
    "metrics": Case.metrics,
    "volume_create": Case.volume_create,
    "volume_list": lambda c, s: c.ours(c.box(s).volume_list(), "name"),
    "volume_get": lambda c, s: c.box(s).volume_get(s["volume"])["name"],
    "volume_remove": lambda c, s: c.box(s).volume_remove(s["volume"]),
    "secret_set": lambda c, s: c.box(s).secret_set(s["key"], s["value"]),
    "secret_list": lambda c, s: {e["key"]: e.get("value") or "" for e in c.box(s).secret_list()},
    "secret_remove": lambda c, s: c.box(s).secret_remove(s["key"]),
    "snapshot_create": lambda c, s: c.box(s).snapshot_create(s["snapshot"])["id"],
    "snapshots": lambda c, s: c.ours(c.client.snapshots(), "id"),
    "snapshot_restore": Case.snapshot_restore,
    "snapshot_remove": lambda c, s: c.box(s).snapshot_remove(s["snapshot"]),
}


def cases(folder: Path = CONFORMANCE / "live") -> List[str]:
    found = sorted(p.stem for p in folder.glob("*.json"))
    if not found:
        raise AssertionError(f"no cases in {folder}")
    return found


def steps_of(case: str, folder: Path = CONFORMANCE / "live") -> List[Dict[str, Any]]:
    steps = json.loads((folder / f"{case}.json").read_text("utf-8"))["steps"]
    if not steps:
        raise AssertionError(f"{case} has no steps")
    joined = {s["of"] for s in steps if s["op"] == "join"}
    for step in steps:
        if step.get("start", "") not in joined | {""} and {"expect", "error"} & set(step):
            raise AssertionError(f"{case}: {step['start']} expects something and is never joined")
    return steps


def missing_ops() -> List[str]:
    """The steps live-methods.json says this SDK has no method for."""
    ops = json.loads((CONFORMANCE / "live-methods.json").read_text("utf-8"))["ops"]
    return sorted(op for op, entry in ops.items() if LANGUAGE in entry.get("missing", []))


def missing_for(case: str) -> List[str]:
    return sorted({s["op"] for s in steps_of(case)} - {"join"} - set(OPS))
