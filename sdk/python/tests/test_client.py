"""Unit tests for the Python SDK using an in-process fake NDJSON helper."""

import contextlib
import json
import os
import shutil
import socket
import sys
import tempfile
import threading
import time
import unittest
from unittest import mock
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

from nanosandbox import NanosbError, SandboxBuilder, SandboxClient, VolumeBuilder  # noqa: E402
from nanosandbox.client import PROTOCOL_MAX, PROTOCOL_MIN, _Conn  # noqa: E402


def listen(path: str):
    """A listener on endpoint ``path`` with the socket API the fake uses
    (``settimeout``, ``accept``, ``close``): a Unix socket, or on Windows the
    named pipe the path maps to (plus its endpoint file)."""
    if os.name == "nt":
        from nanosandbox._winpipe import PipeListener

        return PipeListener(path)
    listener = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    listener.bind(path)
    listener.listen(16)
    return listener


def hang_up(conn) -> None:
    """At once: a socket that is only closed stays while a file made of it does."""
    with contextlib.suppress(OSError):
        conn.shutdown(socket.SHUT_RDWR)


class FakeHelper:
    """A scripted NDJSON helper on a temp endpoint (Unix socket; named pipe
    on Windows)."""

    def __init__(self, protocol: str = PROTOCOL_MAX, capabilities=None) -> None:
        self._dir = tempfile.mkdtemp(prefix="nanosb-py-")
        self.path = os.path.join(self._dir, "helper.sock")
        self._listener = listen(self.path)
        self.protocol = protocol
        self.capabilities = capabilities or ["lifecycle", "exec", "fs", "logs", "metrics"]
        self.hellos = []
        self._queue = []
        self._lock = threading.Lock()
        self._last = None
        self._stop = False
        self._broken = None
        self._thread = threading.Thread(target=self._serve, daemon=True)
        self._thread.start()

    def push(self, obj) -> None:
        with self._lock:
            self._queue.append(json.dumps(obj, separators=(",", ":"), ensure_ascii=False))

    def _pop(self):
        with self._lock:
            return self._queue.pop(0) if self._queue else None

    def last_request(self):
        with self._lock:
            return self._last

    def _serve(self) -> None:
        self._listener.settimeout(0.2)
        while not self._stop:
            try:
                conn, _ = self._listener.accept()
            except socket.timeout:
                continue
            except OSError:
                break
            threading.Thread(target=self._handle, args=(conn,), daemon=True).start()

    @staticmethod
    def _is_streaming(req) -> bool:
        rtype = req.get("type")
        if rtype in ("exec_stream", "attach", "metrics_stream"):
            return True
        if rtype == "logs" and req.get("follow"):
            return True
        return False

    @staticmethod
    def _is_terminal(line: str) -> bool:
        try:
            obj = json.loads(line)
        except json.JSONDecodeError:
            return False
        if obj.get("type") == "guest":
            return obj.get("event") in ("exit", "error")
        if obj.get("type") == "event":
            return obj.get("event") == "done"
        return False

    def _handle(self, conn) -> None:
        try:
            self._answer(conn)
        except OSError:
            pass  # the client has gone
        except Exception as e:  # noqa: BLE001 - raised by close()
            self._broken = e
            hang_up(conn)
        finally:
            conn.close()

    def _answer(self, conn) -> None:
        reader = conn.makefile("rb")
        while True:
            line = reader.readline()
            if not line:
                break
            req = json.loads(line.decode())
            if req.get("type") != "hello":
                with self._lock:
                    self._last = req
            if req.get("type") == "hello":
                with self._lock:
                    self.hellos.append(req)
                resp = {
                    "type": "hello_ok",
                    "protocol": self.protocol,
                    "helper_version": "test",
                    "capabilities": self.capabilities,
                }
                conn.sendall((json.dumps(resp) + "\n").encode())
                continue
            streaming = self._is_streaming(req)
            scripted = self._pop()
            if scripted is None:
                scripted = json.dumps({"type": "error", "code": "internal", "message": "no script"})
            conn.sendall((scripted + "\n").encode())
            if streaming and not self._is_terminal(scripted):
                # Flush the rest of the scripted stream without waiting for
                # another request line (the client only sends one for streams).
                while True:
                    nxt = self._pop()
                    if nxt is None:
                        break
                    conn.sendall((nxt + "\n").encode())
                    if self._is_terminal(nxt):
                        break

    def close(self) -> None:
        """Raises what broke the helper itself: a test that failed did so for that."""
        self._stop = True
        try:
            self._listener.close()
        except OSError:
            pass
        shutil.rmtree(self._dir, ignore_errors=True)
        if self._broken:
            raise self._broken


class ClientTest(unittest.TestCase):
    def setUp(self) -> None:
        self.helper = FakeHelper()

    def tearDown(self) -> None:
        self.helper.close()

    def test_handshake_and_capabilities(self) -> None:
        client = SandboxClient.connect(self.helper.path)
        self.assertIn("lifecycle", client.capabilities())
        self.assertTrue(client.supports("exec"))
        self.assertEqual(client.protocol_version(), "1.1.0")
        self.assertEqual(client.helper_version(), "test")

    def test_hello_offers_1_0_0_through_1_1_0(self) -> None:
        SandboxClient.connect(self.helper.path)
        hello = self.helper.hellos[0]
        self.assertEqual(hello["protocol_min"], "1.0.0")
        self.assertEqual(hello["protocol_max"], "1.1.0")
        self.assertEqual((PROTOCOL_MIN, PROTOCOL_MAX), ("1.0.0", "1.1.0"))
        self.assertEqual(hello["client"], "nanosandbox-python")
        self.assertIs(hello["accept_unknown_capabilities"], True)

    def test_unknown_capability_is_tolerated(self) -> None:
        self.helper.capabilities = ["lifecycle", "shared_volumes", "added_later"]
        client = SandboxClient.connect(self.helper.path)
        self.assertTrue(client.supports("shared_volumes"))
        self.assertTrue(client.supports("lifecycle"))

    def test_missing_endpoint_is_file_not_found(self) -> None:
        missing = os.path.join(tempfile.gettempdir(), f"nanosb-py-missing-{os.getpid()}.sock")
        with self.assertRaises(FileNotFoundError):
            SandboxClient.connect(missing)

    def test_concurrent_read_and_write_on_one_connection(self) -> None:
        # A read blocked in one thread must not stall a write from another
        # (on Windows this needs overlapped pipe I/O).
        self.helper.push({"type": "pong", "version": "7"})
        conn = _Conn(self.helper.path)
        got = []
        reader = threading.Thread(target=lambda: got.append(conn.recv()), daemon=True)
        reader.start()
        try:
            reader.join(0.2)
            self.assertTrue(reader.is_alive())
            conn.send({"type": "ping"})
            reader.join(10)
            self.assertFalse(reader.is_alive(), "read never completed")
            self.assertEqual(got[0]["version"], "7")
        finally:
            conn.close()

    def test_read_timeout(self) -> None:
        conn = _Conn(self.helper.path)
        try:
            conn._sock.settimeout(0.2)
            self.assertEqual(conn._sock.gettimeout(), 0.2)
            with self.assertRaises(socket.timeout):
                conn.recv()
        finally:
            conn.close()

    def test_close_wakes_a_blocked_reader(self) -> None:
        conn = _Conn(self.helper.path)
        errors = []

        def read() -> None:
            try:
                conn.recv()
            except (NanosbError, OSError, ValueError) as e:
                errors.append(e)

        reader = threading.Thread(target=read, daemon=True)
        reader.start()
        reader.join(0.2)
        closer = threading.Thread(target=conn.close, daemon=True)
        closer.start()
        closer.join(10)
        self.assertFalse(closer.is_alive(), "close waits for the reader")
        reader.join(10)
        self.assertFalse(reader.is_alive(), "close did not wake the reader")


    def test_ping(self) -> None:
        self.helper.push({"type": "pong", "version": "9"})
        client = SandboxClient.connect(self.helper.path)
        self.assertEqual(client.ping(), "9")

    def test_list(self) -> None:
        self.helper.push(
            {"type": "list", "sandboxes": [{"name": "a", "state": "running", "image": "alpine"}]}
        )
        client = SandboxClient.connect(self.helper.path)
        self.assertEqual(client.list()[0]["name"], "a")

    def test_exec(self) -> None:
        self.helper.push(
            {"type": "exec_result", "exit_code": 0, "stdout": "hi\n", "stderr": "", "duration_ms": 1}
        )
        client = SandboxClient.connect(self.helper.path)
        out = client.sandbox("a").exec("echo", ["hi"])
        self.assertEqual(out["stdout"], "hi\n")

    def test_error_is_typed(self) -> None:
        self.helper.push({"type": "error", "code": "not_found", "message": "nope"})
        client = SandboxClient.connect(self.helper.path)
        with self.assertRaises(NanosbError) as ctx:
            client.get("missing")
        self.assertTrue(ctx.exception.is_not_found())

    def test_fs_write_then_read(self) -> None:
        self.helper.push({"type": "ok", "version": "1"})
        self.helper.push({"type": "fs_data", "data_base64": "aGVsbG8=", "eof": True})
        client = SandboxClient.connect(self.helper.path)
        box = client.sandbox("a")
        box.fs_write("/tmp/x", b"hello")
        self.assertEqual(box.fs_read("/tmp/x"), b"hello")

    def test_long_non_ascii_text_is_kept(self) -> None:
        # Whatever a read's size, one half has a character across its end.
        text = "\u00e9" * 60000 + "a" + "\u00e9" * 60000
        self.helper.push({"type": "fs_content", "content": text})
        client = SandboxClient.connect(self.helper.path)
        self.assertEqual(client.sandbox("a").fs_read_to_string("/tmp/a"), text)

    def test_exec_stream(self) -> None:
        self.helper.push({"type": "ok", "version": "1"})
        self.helper.push({"type": "guest", "event": "stdout", "data": "a"})
        self.helper.push({"type": "guest", "event": "exit", "code": 0})
        client = SandboxClient.connect(self.helper.path)
        events = []
        code = client.sandbox("a").exec_stream({"command": "x"}, events.append)
        self.assertEqual(code, 0)
        self.assertEqual(events[0]["data"], "a")

    def test_builder(self) -> None:
        spec = (
            SandboxBuilder("alpine")
            .with_name("demo")
            .with_resources(2, 512)
            .publish_tcp(8080, 80)
            .with_label("team", "sdk")
            .build()
        )
        self.assertEqual(spec["name"], "demo")
        self.assertEqual(spec["network"]["publish"][0]["protocol"], "tcp")
        self.assertEqual(spec["labels"]["team"], "sdk")

    def test_builder_mount_and_secret_methods(self) -> None:
        spec = (
            SandboxBuilder("alpine")
            .detached(False)
            .hostname("box")
            .mount_file("/host/f", "/guest/f")
            .mount_tmpfs("/tmp")
            .mount_options(["noexec", "nosuid"])
            .mount_owner(1000, 1000)
            .secret_env("API_KEY", "api-key")
            .build()
        )
        self.assertFalse(spec["detached"])
        self.assertEqual(spec["hostname"], "box")
        self.assertTrue(spec["mounts"][0]["file"])
        self.assertTrue(spec["mounts"][1]["tmpfs"])
        self.assertEqual(spec["mounts"][1]["mount_type"], "tmpfs")
        self.assertEqual(spec["mounts"][1]["options"], ["noexec", "nosuid"])
        self.assertEqual(spec["mounts"][1]["uid"], 1000)
        self.assertEqual(spec["mounts"][1]["gid"], 1000)
        self.assertEqual(spec["secret_env"]["API_KEY"], "api-key")

    def test_builder_fields_set_directly(self) -> None:
        builder = SandboxBuilder("alpine")
        builder.hostname = "box"
        builder.detached = False
        builder.secret_env = {"A": "a"}
        spec = builder.secret_env("B", "b").build()
        self.assertEqual(spec["hostname"], "box")
        self.assertIs(spec["detached"], False)
        self.assertEqual(spec["secret_env"], {"A": "a", "B": "b"})

    def test_volume_builder(self) -> None:
        vol = VolumeBuilder("data").with_dir("/tmp/data").volume_quota(1024).build()
        self.assertEqual(vol["name"], "data")
        self.assertEqual(vol["dir"], "/tmp/data")
        self.assertEqual(vol["quota_bytes"], 1024)
        # Only what was set, and something that can be sent.
        self.assertEqual(json.loads(json.dumps(vol)), vol)
        self.assertEqual(VolumeBuilder("data").build(), {"name": "data"})
        by_method = VolumeBuilder("data").disk_image("/a.raw").disk_image("/b.raw").fstype("ext4")
        by_name = VolumeBuilder("data", disk_image="/b.raw", fstype="ext4")
        want = {"name": "data", "disk_image": "/b.raw", "fstype": "ext4"}
        self.assertEqual(by_method.build(), want)
        self.assertEqual(by_name.build(), want)
        by_field = VolumeBuilder("data", disk_image="/a.raw")
        by_field.disk_image = "/b.raw"
        by_field.fstype = "xfs"
        self.assertEqual(by_field.fstype("ext4").build(), want)

    def test_volume_builder_sends_only_what_was_set(self) -> None:
        self.assertEqual(VolumeBuilder("data").build(), {"name": "data"})
        self.assertEqual(
            VolumeBuilder("data").disk_image("/v/data.raw").fstype("ext4").build(),
            {"name": "data", "disk_image": "/v/data.raw", "fstype": "ext4"},
        )
        self.assertEqual(
            VolumeBuilder("data", disk_image="/v/data.raw", fstype="ext4").build(),
            {"name": "data", "disk_image": "/v/data.raw", "fstype": "ext4"},
        )

    def test_shared_volume_builder(self) -> None:
        self.assertEqual(
            VolumeBuilder.shared("home", 1 << 30).build(),
            {"name": "home", "quota_bytes": 1 << 30, "managed": True},
        )

    def test_builder_mount_volume(self) -> None:
        spec = (
            SandboxBuilder("alpine")
            .mount_volume("home", "/home/developer")
            .mount_volume("data", "/data", readonly=True)
            .build()
        )
        self.assertEqual(
            spec["mounts"],
            [
                {"volume": "home", "guest_path": "/home/developer", "readonly": False},
                {"volume": "data", "guest_path": "/data", "readonly": True},
            ],
        )

    def test_modify(self) -> None:
        self.helper.push({"type": "ok", "version": "1"})
        client = SandboxClient.connect(self.helper.path)
        client.sandbox("a").modify({"idle_timeout_secs": 300, "labels": {"team": "sdk"}})

    def test_wait_until_stopped(self) -> None:
        self.helper.push({"type": "wait", "exit_code": 0, "exited_at_ms": 1000, "state": "stopped"})
        client = SandboxClient.connect(self.helper.path)
        state = client.sandbox("a").wait_until_stopped(5)
        self.assertEqual(state, "stopped")

    def test_wait_returns_triple(self) -> None:
        self.helper.push({"type": "wait", "exit_code": 7, "exited_at_ms": 1234, "state": "stopped"})
        client = SandboxClient.connect(self.helper.path)
        result = client.sandbox("a").wait()
        self.assertEqual(result, (7, 1234, "stopped"))

    def test_wait_sends_timeout_secs(self) -> None:
        self.helper.push({"type": "wait", "exit_code": 0, "exited_at_ms": 1, "state": "stopped"})
        client = SandboxClient.connect(self.helper.path)
        client.sandbox("a").wait(5)
        self.assertEqual(self.helper.last_request()["timeout_secs"], 5)

    def test_kill_with_sends_signal(self) -> None:
        self.helper.push({"type": "ok", "version": "1"})
        client = SandboxClient.connect(self.helper.path)
        client.sandbox("a").kill_with(15)
        self.assertEqual(self.helper.last_request()["signal"], 15)

    def test_restart_sends_type_and_name(self) -> None:
        self.helper.push({"type": "ok", "version": "1"})
        client = SandboxClient.connect(self.helper.path)
        client.sandbox("a").restart()
        req = self.helper.last_request()
        self.assertEqual(req["type"], "restart")
        self.assertEqual(req["name"], "a")

    def test_start_sends_the_environment_to_a_helper_that_takes_it(self) -> None:
        sandbox = SandboxClient.connect(self.helper.path).sandbox("a")
        with self.assertRaises(NanosbError) as ctx:
            sandbox.start({"K": "v"})
        self.assertEqual(ctx.exception.code, "unsupported")
        self.helper.capabilities = ["lifecycle", "start_env"]
        sandbox = SandboxClient.connect(self.helper.path).sandbox("a")
        for verb, call in (("start", sandbox.start), ("restart", sandbox.restart)):
            self.helper.push({"type": "ok", "version": "1"})
            call({"K": "v"})
            req = self.helper.last_request()
            self.assertEqual((req["type"], req["env"]), (verb, {"K": "v"}))

    def test_wait_error_raises(self) -> None:
        self.helper.push({"type": "error", "code": "not_found", "message": "nope"})
        client = SandboxClient.connect(self.helper.path)
        with self.assertRaises(NanosbError) as ctx:
            client.sandbox("a").wait()
        self.assertTrue(ctx.exception.is_not_found())

    def test_shell_stream(self) -> None:
        self.helper.push({"type": "ok", "version": "1"})
        self.helper.push({"type": "guest", "event": "stdout", "data": "hi"})
        self.helper.push({"type": "guest", "event": "exit", "code": 0})
        client = SandboxClient.connect(self.helper.path)
        out = []
        code = client.sandbox("a").shell_stream("echo hi", out.append)
        self.assertEqual(code, 0)
        self.assertEqual(out[0]["data"], "hi")

    def test_attach_session_drives_input_resize_and_reads_events(self) -> None:
        self.helper.push({"type": "ok", "version": "1"})  # attach ack
        self.helper.push({"type": "ok", "version": "1"})  # send_input ack
        self.helper.push({"type": "ok", "version": "1"})  # resize ack
        self.helper.push({"type": "guest", "event": "stdout", "data": "hi"})
        self.helper.push({"type": "guest", "event": "exit", "code": 0})
        client = SandboxClient.connect(self.helper.path)
        session = client.sandbox("a").attach_session()
        try:
            session.send_input(b"x")
            session.resize(80, 24)
            out = []
            while True:
                ev = session.read_events()
                if ev is None:
                    break
                out.append(ev["data"])
            self.assertEqual(out, ["hi"])
        finally:
            session.close()

    def _attach_with(self, *frames):
        """An attach session whose helper answers with ``frames`` after the ack."""
        self.helper.push({"type": "ok", "version": "1"})
        for frame in frames:
            self.helper.push(frame)
        session = SandboxClient.connect(self.helper.path).sandbox("a").attach_session()
        self.addCleanup(session.close)
        return session

    @staticmethod
    def _stdout(data):
        return {"type": "guest", "event": "stdout", "data": data}

    def test_attach_keeps_output_that_comes_before_an_ack(self) -> None:
        ok = {"type": "ok", "version": "1"}
        session = self._attach_with(
            self._stdout("one"), self._stdout("two"), ok,
            self._stdout("three"), ok,
            self._stdout("four"), {"type": "guest", "event": "exit", "code": 0},
        )
        session.send_input(b"x")
        session.resize(80, 24)
        out = [session.read_events()["data"] for _ in range(4)]
        self.assertEqual(out, ["one", "two", "three", "four"])
        self.assertIsNone(session.read_events())
        self.assertIsNone(session.read_events())  # still the end

    def test_attach_keeps_an_end_that_comes_before_an_ack(self) -> None:
        session = self._attach_with(
            self._stdout("last"), {"type": "guest", "event": "exit", "code": 0}
        )
        with self.assertRaises(NanosbError) as ctx:
            session.send_input(b"x")
        self.assertEqual(ctx.exception.code, "transport")
        self.assertEqual(session.read_events()["data"], "last")
        self.assertIsNone(session.read_events())
        self.assertIsNone(session.read_events())
        with self.assertRaises(NanosbError):
            session.resize(80, 24)

    def test_attach_raises_an_error_that_answers_input(self) -> None:
        session = self._attach_with(
            self._stdout("kept"), {"type": "error", "code": "io", "message": "no pty"}
        )
        with self.assertRaises(NanosbError) as ctx:
            session.resize(80, 24)
        self.assertEqual(ctx.exception.code, "io")
        self.assertEqual(session.read_events()["data"], "kept")
        self._assert_ended(session)

    def test_attach_ends_with_an_error_met_while_reading(self) -> None:
        session = self._attach_with(
            self._stdout("kept"), {"type": "error", "code": "io", "message": "gone"}
        )
        self.assertEqual(session.read_events()["data"], "kept")
        with self.assertRaises(NanosbError) as ctx:
            session.read_events()
        self.assertEqual(ctx.exception.code, "io")
        self._assert_ended(session)

    def _assert_ended(self, session) -> None:
        """The helper sends nothing more after an error and keeps the
        connection open: a further read must not wait for it."""
        session._conn._sock.settimeout(5)
        self.assertIsNone(session.read_events())
        self.assertIsNone(session.read_events())

    def test_metrics_stream(self) -> None:
        self.helper.push({"type": "ok", "version": "1"})
        self.helper.push(
            {
                "type": "event",
                "event": "metrics",
                "cpu_percent": 1.5,
                "memory_used_bytes": 10,
                "memory_total_bytes": 100,
                "disk_used_bytes": 0,
                "disk_total_bytes": 0,
                "net_rx_bytes": 0,
                "net_tx_bytes": 0,
                "timestamp_ms": 0,
            }
        )
        self.helper.push({"type": "event", "event": "done"})
        client = SandboxClient.connect(self.helper.path)
        samples = []
        client.sandbox("a").metrics_stream(100, samples.append)
        self.assertEqual(len(samples), 1)
        self.assertEqual(samples[0]["cpu_percent"], 1.5)

    def test_logs_with_cursor_and_source(self) -> None:
        self.helper.push(
            {
                "type": "logs",
                "lines": [{"cursor": 5, "timestamp_ms": 0, "source": "stdout", "data": "x"}],
                "next_cursor": 6,
            }
        )
        client = SandboxClient.connect(self.helper.path)
        lines = client.sandbox("a").logs_with(tail=10, cursor=5, source="stdout")
        self.assertEqual(len(lines), 1)
        self.assertEqual(lines[0]["cursor"], 5)

    def test_logs_follow_with_cursor_and_source(self) -> None:
        self.helper.push({"type": "ok", "version": "1"})
        self.helper.push(
            {"type": "event", "event": "log", "cursor": 5, "timestamp_ms": 0, "source": "stdout", "data": "x"}
        )
        self.helper.push({"type": "event", "event": "done"})
        client = SandboxClient.connect(self.helper.path)
        out = []
        client.sandbox("a").logs_follow_with(out.append, tail=10, cursor=5, source="stdout")
        self.assertEqual([line["data"] for line in out], ["x"])

    def test_fs_read_range(self) -> None:
        self.helper.push({"type": "fs_data", "data_base64": "aGVsbG8=", "eof": True})
        client = SandboxClient.connect(self.helper.path)
        self.assertEqual(client.sandbox("a").fs_read_range("/tmp/x", 0, 5), b"hello")

    def test_fs_read_stream_chunks(self) -> None:
        self.helper.push({"type": "fs_data", "data_base64": "aGVsbG8=", "eof": True})
        self.helper.push({"type": "fs_data", "data_base64": "", "eof": True})
        client = SandboxClient.connect(self.helper.path)
        out = bytearray()
        client.sandbox("a").fs_read_stream("/tmp/x", 3, out.extend)
        self.assertEqual(bytes(out), b"hello")

    def test_fs_write_stream(self) -> None:
        self.helper.push({"type": "ok", "version": "1"})  # opening ack
        self.helper.push({"type": "ok", "version": "1"})  # chunk 1 ack
        self.helper.push({"type": "ok", "version": "1"})  # chunk 2 ack
        client = SandboxClient.connect(self.helper.path)
        client.sandbox("a").fs_write_stream("/tmp/big.bin", b"chunk1chunk2", 6)

    def test_volume_get_remove_and_fs(self) -> None:
        self.helper.push({"type": "volume", "name": "data", "dir": "/tmp/vol-data", "used_bytes": 0})
        self.helper.push({"type": "volume", "name": "data", "dir": "/tmp/vol-data", "used_bytes": 0})
        self.helper.push({"type": "ok", "version": "1"})
        client = SandboxClient.connect(self.helper.path)
        box = client.sandbox("a")
        self.assertEqual(box.volume_get("data")["name"], "data")
        self.assertEqual(box.volume_fs("data"), "/tmp/vol-data")
        box.volume_remove("data")

    def test_host_volume_calls_send_no_sandbox_name(self) -> None:
        home = {"type": "volume", "name": "home", "used_bytes": 0, "managed": True}
        client = SandboxClient.connect(self.helper.path)

        def call(response, method, *args):
            self.helper.push(response)
            result = method(*args)
            return result, self.helper.last_request()

        spec = VolumeBuilder.shared("home", 1 << 30).build()
        result, request = call(home, client.volume_create, spec)
        self.assertEqual(result, home)
        self.assertEqual(request, {"type": "volume_create", "volume": spec})

        result, request = call({"type": "volumes", "volumes": [home]}, client.volume_list)
        self.assertEqual(result, [home])
        self.assertEqual(request, {"type": "volume_list"})

        result, request = call(home, client.volume_get, "home")
        self.assertEqual(result, home)
        self.assertEqual(request, {"type": "volume_get", "volume": "home"})

        result, request = call({"type": "ok", "version": "1"}, client.volume_remove, "home")
        self.assertIsNone(result)
        self.assertEqual(request, {"type": "volume_remove", "volume": "home"})

    def test_shared_volume_versions(self) -> None:
        v1 = {"id": "v1", "volume": "home", "created_at_ms": 1000, "reason": "manual", "disk_bytes": 1}
        v2 = {"id": "v2", "volume": "home", "created_at_ms": 2000, "reason": "stop", "disk_bytes": 1}
        client = SandboxClient.connect(self.helper.path)

        self.helper.push({"type": "volume_checkpoint", **v1})
        self.assertEqual(client.volume_checkpoint("home")["id"], "v1")
        self.assertEqual(
            self.helper.last_request(), {"type": "volume_checkpoint", "volume": "home"}
        )

        self.helper.push({"type": "volume_checkpoints", "checkpoints": [v2, v1]})
        self.assertEqual(client.volume_checkpoints("home"), [v2, v1])
        self.assertEqual(
            self.helper.last_request(), {"type": "volume_checkpoints", "volume": "home"}
        )

        self.helper.push({"type": "volume", "name": "home", "used_bytes": 0})
        self.assertEqual(client.volume_restore("home", "v1")["name"], "home")
        self.assertEqual(
            self.helper.last_request(),
            {"type": "volume_restore", "volume": "home", "checkpoint": "v1"},
        )

        self.helper.push({"type": "volume", "name": "home 2", "used_bytes": 0})
        self.assertEqual(client.volume_copy("home", "home 2")["name"], "home 2")
        self.assertEqual(
            self.helper.last_request(),
            {"type": "volume_copy", "volume": "home", "new_name": "home 2"},
        )

    def test_restore_of_a_volume_in_use_is_invalid_state(self) -> None:
        self.helper.push({"type": "error", "code": "invalid_state", "message": "in use"})
        client = SandboxClient.connect(self.helper.path)
        with self.assertRaises(NanosbError) as ctx:
            client.volume_restore("home", "v1")
        self.assertEqual(ctx.exception.code, "invalid_state")

    def test_mount_add(self) -> None:
        self.helper.push({"type": "ok", "version": "1"})
        client = SandboxClient.connect(self.helper.path)
        client.sandbox("a").mount_add(
            {"host_path": "data", "guest_path": "/mnt/data", "mount_type": "bind"}
        )

    def test_secret_remove(self) -> None:
        self.helper.push({"type": "ok", "version": "1"})
        client = SandboxClient.connect(self.helper.path)
        client.sandbox("a").secret_remove("API_KEY")

    def test_snapshot_restore_fork_remove(self) -> None:
        self.helper.push({"type": "ok", "version": "1"})
        self.helper.push({"type": "ok", "version": "1"})
        self.helper.push({"type": "ok", "version": "1"})
        client = SandboxClient.connect(self.helper.path)
        box = client.sandbox("a")
        box.snapshot_restore("snap-1", "box")
        box.snapshot_fork("snap-1", "forked")
        box.snapshot_remove("snap-1")

    def test_list_page_returns_next_cursor(self) -> None:
        self.helper.push(
            {
                "type": "list",
                "sandboxes": [{"name": "a", "state": "running", "image": "alpine"}],
                "next_cursor": "abc",
            }
        )
        client = SandboxClient.connect(self.helper.path)
        page = client.list_page(limit=10, cursor="prev", label="team=sdk")
        self.assertEqual(len(page["sandboxes"]), 1)
        self.assertEqual(page["next_cursor"], "abc")

    def test_list_with_label(self) -> None:
        self.helper.push(
            {"type": "list", "sandboxes": [{"name": "a", "state": "running", "image": "alpine"}]}
        )
        client = SandboxClient.connect(self.helper.path)
        self.assertEqual(client.list_with_label("team=sdk")[0]["name"], "a")

    def test_snapshots(self) -> None:
        self.helper.push(
            {
                "type": "snapshots",
                "snapshots": [{"id": "snap-1", "sandbox": "box", "created_at_ms": 1000}],
            }
        )
        client = SandboxClient.connect(self.helper.path)
        self.assertEqual(client.snapshots()[0]["id"], "snap-1")


class AttachConcurrentTest(unittest.TestCase):
    """One thread reads an attach session while another writes to it."""

    INPUTS = 2000

    def _echo_console(self, conn, broken) -> None:
        """A console that prints each input before it is acked and, for every
        third input, once more after. ``exit`` ends it; ``end`` and ``fail`` end
        it, with an exit or an error, in place of the ack. After a resize to
        one column it reads the first byte of what comes, sends an error and
        hangs up."""
        failure = b'{"type":"error","code":"io","message":"gone"}\n'
        ok = '{"type":"ok","version":"1"}\n'
        n = 0
        try:
            requests = conn.makefile("rb")
            for line in requests:
                req = json.loads(line)
                out = json.dumps({"type": "guest", "event": "stdout", "data": req.get("data")}) + "\n"
                answer = ok
                if req["type"] == "hello":
                    answer = '{"type":"hello_ok","protocol":"1.1.0","capabilities":["exec"]}\n'
                elif req.get("data") == "exit":
                    answer = ok + '{"type":"guest","event":"exit","code":0}\n'
                elif req.get("data") == "end":
                    answer = '{"type":"guest","event":"exit","code":0}\n'
                elif req.get("data") == "fail":
                    answer = failure.decode()
                elif req.get("cols") == 1:
                    conn.sendall(ok.encode())
                    requests.read(1)
                    conn.sendall(failure)
                    conn.shutdown(socket.SHUT_RDWR)
                    return
                elif req["type"] == "attach_input":
                    answer = out + ok + (out if n % 3 == 0 else "")
                    n += 1
                conn.sendall(answer.encode())
        except OSError:
            pass
        except Exception as e:  # noqa: BLE001 - before the client sees the end of it
            broken.append(e)
            hang_up(conn)
        finally:
            conn.close()

    def _helper_works(self) -> None:
        """A fault of the fake helper is what a test fails with, not what came of it."""
        if self.broken:
            raise AssertionError("the fake helper broke") from self.broken[0]

    def _serve(self, listener, broken) -> None:
        while True:
            try:
                conn, _ = listener.accept()
            except OSError:
                return
            threading.Thread(target=self._echo_console, args=(conn, broken), daemon=True).start()

    def setUp(self) -> None:
        self.broken = []
        self.addCleanup(self._helper_works)
        folder = tempfile.mkdtemp(prefix="nanosb-py-")
        self.addCleanup(shutil.rmtree, folder, ignore_errors=True)
        path = os.path.join(folder, "helper.sock")
        listener = listen(path)
        self.addCleanup(listener.close)
        threading.Thread(target=self._serve, args=(listener, self.broken), daemon=True).start()
        self.session = SandboxClient.connect(path).sandbox("a").attach_session()

    def _background(self, run):
        """Run in a thread; the answer waits for what it returned or raised."""
        done = []

        def target() -> None:
            try:
                done.append(run())
            except Exception as e:  # noqa: BLE001 - handed out below
                done.append(e)

        thread = threading.Thread(target=target, daemon=True)
        thread.start()

        def result():
            thread.join(15)
            self._helper_works()
            self.assertFalse(thread.is_alive(), "the session is stuck")
            return done[0]

        return result

    def _reader(self):
        """Read to the end in a thread."""
        result = self._background(
            lambda: [ev["data"] for ev in iter(self.session.read_events, None)]
        )
        time.sleep(0.1)  # it waits for a frame now
        return result

    def test_close_wakes_a_blocked_reader(self) -> None:
        reader = self._reader()
        self.assertIsNone(self._background(self.session.close)())
        self.assertIsInstance(reader(), Exception)

    def test_the_end_while_reader_and_writer_wait(self) -> None:
        reader = self._reader()
        got = self._background(lambda: self.session.send_input(b"end"))()
        self.assertEqual(getattr(got, "code", got), "transport")
        self.assertEqual(reader(), [])

    def test_an_error_while_reader_and_writer_wait(self) -> None:
        reader = self._reader()
        got = self._background(lambda: self.session.send_input(b"fail"))()
        self.assertEqual(getattr(got, "code", got), "io")
        self.assertEqual(reader(), [], "the error was given out twice")

    def test_an_error_during_a_send_that_fails_is_not_lost(self) -> None:
        for reads in (False, True):  # somebody else
            self.setUp()
            reader = self._reader() if reads else lambda: self.session.read_events() or []
            self.session.resize(1, 24)
            got = self._background(lambda: self.session.send_input(b"x" * (16 << 20)))()
            self.assertEqual(getattr(got, "code", got), "io")
            self.assertEqual(reader(), [], "the error was given out twice")

    def test_a_reason_that_never_comes_is_not_waited_for(self) -> None:
        """A send fails, and the connection does not end: with and without somebody
        who reads. One that fails for another reason fails at once."""
        reader = None
        for error, least in ((socket.timeout("slow"), 0), (BrokenPipeError(), 0.5)):
            for reads in (False, True):
                if reads:
                    self.setUp()
                    reader = self._reader()
                with mock.patch.object(self.session._conn, "send", side_effect=error):
                    began = time.monotonic()
                    self.assertIs(self._background(lambda: self.session.send_input(b"x"))(), error)
                took = time.monotonic() - began
                self.assertTrue(least <= took < least + 5, took)
                self.session.close()
                if reads:
                    self.assertIsInstance(reader(), Exception)
            self.setUp()

    def test_a_large_input_goes_in_frames(self) -> None:
        """Also with another writer: no frame of it comes between them."""
        text = "".join(f"{i}\u20ac" for i in range(40_000))
        reader = self._reader()
        writers = [
            self._background(lambda: self.session.send_input(text.encode())),
            self._background(lambda: [self.session.send_input(b"other") for _ in range(20)]),
        ]
        for writer in writers:
            self.assertNotIsInstance(writer(), Exception)
        self.session.send_input(b"exit")
        frames = [data for data in reader() if data != "other"]
        frames = [data for i, data in enumerate(frames) if i == 0 or data != frames[i - 1]]
        self.assertGreater(len(frames), 3)
        self.assertLessEqual(max(len(data.encode()) for data in frames), 64 * 1024)
        self.assertTrue("".join(frames) == text, "the input is damaged")

    def test_two_writers(self) -> None:
        reader = self._reader()

        def write(name: str) -> None:
            for i in range(500):
                self.session.send_input(f"{name}{i}".encode())

        writers = [self._background(lambda name=name: write(name)) for name in "ab"]
        self.assertEqual([w() for w in writers], [None, None])
        self.session.send_input(b"exit")
        want = {f"{name}{i}" for name in "ab" for i in range(500)}
        self.assertEqual(want - set(reader()), set())

    def test_reads_and_writes_at_the_same_time(self) -> None:
        reader = self._reader()

        def write() -> None:
            for i in range(self.INPUTS):
                self.session.send_input(str(i).encode())
                if i % 10 == 0:
                    self.session.resize(80, 24)
            self.session.send_input(b"exit")

        self.assertIsNone(self._background(write)())
        want = [str(i) for i in range(self.INPUTS) for _ in range(2 if i % 3 == 0 else 1)]
        self.assertTrue(reader() == want, "the output is not whole or not in order")


class NegotiationTest(unittest.TestCase):
    def test_accepts_a_1_0_0_helper(self) -> None:
        helper = FakeHelper(protocol="1.0.0")
        try:
            client = SandboxClient.connect(helper.path)
            self.assertEqual(client.protocol_version(), "1.0.0")
        finally:
            helper.close()

    def test_sees_docker_capabilities_on_1_1_0(self) -> None:
        helper = FakeHelper(
            protocol="1.1.0", capabilities=["lifecycle", "exec", "docker", "docker_bridge", "future"]
        )
        try:
            client = SandboxClient.connect(helper.path)
            self.assertTrue(client.supports("docker"))
            self.assertTrue(client.supports("docker_bridge"))
            self.assertFalse(client.supports("snapshots"))
        finally:
            helper.close()

    def test_rejects_an_unknown_protocol(self) -> None:
        for version in ("2.0.0", "0.9.0", "1.2.0"):
            helper = FakeHelper(protocol=version)
            try:
                with self.assertRaises(NanosbError) as ctx:
                    SandboxClient.connect(helper.path)
                self.assertEqual(ctx.exception.code, "incompatible_version")
            finally:
                helper.close()


if __name__ == "__main__":
    unittest.main()
