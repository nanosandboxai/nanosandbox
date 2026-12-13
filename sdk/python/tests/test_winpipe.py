"""Windows endpoint logic that is pure Python, checked on every OS:
the endpoint path -> named pipe mapping (all shared test vectors) and the
server identity decision (docs/protocol/protocol.md section 2.1)."""

import errno
import json
import os
import socket
import sys
import unittest
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

import nanosandbox  # noqa: E402
from nanosandbox import _winpipe  # noqa: E402
from nanosandbox._winpipe import (  # noqa: E402
    judge_server,
    normalize_endpoint_path,
    windows_pipe_name,
)

_VECTORS = (
    Path(__file__).resolve().parents[3] / "sdk" / "conformance" / "windows-endpoint-vectors.json"
)


class PipeNameVectorsTest(unittest.TestCase):
    def setUp(self) -> None:
        with open(_VECTORS, encoding="utf-8") as fh:
            self.vectors = json.load(fh)["vectors"]
        self.assertGreaterEqual(len(self.vectors), 15)

    def test_every_vector(self) -> None:
        for v in self.vectors:
            with self.subTest(path=v["path"]):
                self.assertEqual(normalize_endpoint_path(v["path"]), v["normalized"])
                self.assertEqual(windows_pipe_name(v["path"]), v["pipe"])

    def test_vectors_as_pathlike_and_bytes(self) -> None:
        v = self.vectors[0]
        self.assertEqual(windows_pipe_name(_Fs(v["path"])), v["pipe"])
        self.assertEqual(windows_pipe_name(os.fsencode(v["path"])), v["pipe"])

    def test_public_export(self) -> None:
        self.assertIs(nanosandbox.windows_pipe_name, windows_pipe_name)


class _Fs:
    def __init__(self, p: str) -> None:
        self.p = p

    def __fspath__(self) -> str:
        return self.p


class PipeNameRulesTest(unittest.TestCase):
    def test_absolute_paths_are_verbatim(self) -> None:
        # No `..`/`.` collapsing for absolute paths.
        self.assertEqual(
            normalize_endpoint_path("C:\\a\\..\\b\\.\\helper.sock"), "c:\\a\\..\\b\\.\\helper.sock"
        )
        self.assertNotEqual(
            windows_pipe_name("C:\\a\\..\\b\\helper.sock"), windows_pipe_name("C:\\b\\helper.sock")
        )

    def test_absolute_detection(self) -> None:
        for p in ("C:\\x", "c:/x", "\\\\server\\share\\x", "//server/share/x", "\\\\?\\C:\\x", "\\\\.\\x"):
            with self.subTest(p=p):
                self.assertTrue(_winpipe._is_absolute(p))
        for p in ("helper.sock", ".\\x", "\\x", "/x", "C:x", "1:\\x", "é:\\x"):
            with self.subTest(p=p):
                self.assertFalse(_winpipe._is_absolute(p))

    def test_relative_paths_resolve_against_cwd(self) -> None:
        cwd = "C:\\Work\\Dir"
        self.assertEqual(
            normalize_endpoint_path("helper.sock", cwd=cwd), "c:\\work\\dir\\helper.sock"
        )
        self.assertEqual(
            windows_pipe_name("helper.sock", cwd=cwd), windows_pipe_name("C:\\Work\\Dir\\helper.sock")
        )
        self.assertEqual(normalize_endpoint_path(".\\a\\..\\h.sock", cwd=cwd), "c:\\work\\dir\\h.sock")
        self.assertEqual(normalize_endpoint_path("\\h.sock", cwd=cwd), "c:\\h.sock")
        self.assertEqual(normalize_endpoint_path("C:h.sock", cwd=cwd), "c:\\work\\dir\\h.sock")
        self.assertEqual(normalize_endpoint_path("sub/h.sock", cwd=cwd), "c:\\work\\dir\\sub\\h.sock")

    @unittest.skipUnless(os.name == "nt", "GetFullPathNameW resolution needs Windows")
    def test_relative_path_uses_the_process_cwd_on_windows(self) -> None:
        expected = windows_pipe_name(os.path.join(os.getcwd(), "helper.sock"))
        self.assertEqual(windows_pipe_name("helper.sock"), expected)

    def test_verbatim_prefixes(self) -> None:
        self.assertEqual(normalize_endpoint_path("\\\\?\\C:\\X"), "c:\\x")
        self.assertEqual(normalize_endpoint_path("\\\\?\\UNC\\Srv\\Sh\\x"), "\\\\srv\\sh\\x")
        self.assertEqual(normalize_endpoint_path("//?/UNC/srv/sh/x"), "\\\\srv\\sh\\x")
        # Only the exact `UNC` component is the UNC verbatim form.
        self.assertEqual(normalize_endpoint_path("\\\\?\\unc\\srv\\x"), "unc\\srv\\x")
        self.assertEqual(normalize_endpoint_path("\\\\.\\pipe\\x"), "\\\\.\\pipe\\x")

    def test_unicode_lowercase(self) -> None:
        self.assertEqual(normalize_endpoint_path("C:\\İ"), "c:\\i\u0307")
        self.assertEqual(normalize_endpoint_path("C:\\ΟΔΟΣ\\ΣΑ"), "c:\\οδος\\σα")

    def test_shape(self) -> None:
        name = windows_pipe_name("C:\\x\\helper.sock")
        self.assertTrue(name.startswith("\\\\.\\pipe\\nanosb-"))
        suffix = name[len("\\\\.\\pipe\\nanosb-"):]
        self.assertEqual(len(suffix), 16)
        int(suffix, 16)


class _WinErr(OSError):
    def __init__(self, code: int) -> None:
        super().__init__(code, f"winerror {code}")
        self.winerror = code


class JudgeServerTest(unittest.TestCase):
    PIPE = "\\\\.\\pipe\\nanosb-0123456789abcdef"

    def judge(self, token_user, token_error, owner):
        return judge_server(b"me", token_user, token_error, owner, self.PIPE, lambda a, b: a == b)

    def no_owner(self):
        raise AssertionError("owner must not be consulted")

    def test_step1_same_user_accepts(self) -> None:
        self.judge(b"me", None, self.no_owner)

    def test_step1_other_user_rejects(self) -> None:
        with self.assertRaises(PermissionError) as ctx:
            self.judge(b"mallory", None, self.no_owner)
        self.assertIn(self.PIPE, str(ctx.exception))
        self.assertEqual(ctx.exception.errno, errno.EACCES)

    def test_step2_access_denied_falls_back_to_owner(self) -> None:
        self.judge(None, _WinErr(_winpipe.ERROR_ACCESS_DENIED), lambda: b"me")
        with self.assertRaises(PermissionError) as ctx:
            self.judge(None, _WinErr(_winpipe.ERROR_ACCESS_DENIED), lambda: b"mallory")
        self.assertIn(self.PIPE, str(ctx.exception))

    def test_step2_owner_lookup_failure_rejects(self) -> None:
        def broken():
            raise _WinErr(1)

        with self.assertRaises(PermissionError) as ctx:
            self.judge(None, _WinErr(_winpipe.ERROR_ACCESS_DENIED), broken)
        self.assertIn(self.PIPE, str(ctx.exception))

    def test_step3_other_failures_reject(self) -> None:
        for code in (2, 6, 87, 1314):
            with self.subTest(code=code):
                with self.assertRaises(PermissionError) as ctx:
                    self.judge(None, _WinErr(code), self.no_owner)
                self.assertIn(self.PIPE, str(ctx.exception))


class WindowsConstantsTest(unittest.TestCase):
    def test_dial_flags(self) -> None:
        self.assertEqual(_winpipe.SECURITY_SQOS_PRESENT, 0x00100000)
        self.assertEqual(_winpipe.SECURITY_IDENTIFICATION, 1 << 16)
        self.assertEqual(_winpipe.FILE_FLAG_OVERLAPPED, 0x40000000)
        self.assertEqual(_winpipe.ERROR_PIPE_BUSY, 231)
        self.assertEqual(_winpipe.ERROR_ACCESS_DENIED, 5)
        self.assertEqual(_winpipe.CONNECT_BUSY_WAIT_SECS, 5.0)

    def test_timeout_ms(self) -> None:
        self.assertEqual(_winpipe._timeout_ms(None), _winpipe.INFINITE)
        self.assertEqual(_winpipe._timeout_ms(0), 0)
        self.assertEqual(_winpipe._timeout_ms(0.0001), 1)
        self.assertEqual(_winpipe._timeout_ms(1.5), 1500)
        self.assertEqual(_winpipe._timeout_ms(1e12), _winpipe.INFINITE - 1)


class _FakeOv:
    """A scripted ``_winapi.Overlapped``."""

    def __init__(self, data=b"", written=0, error=None, complete_on_cancel=False):
        self.event = 7
        self.data = data
        self.written = written
        self.error = error
        self.complete_on_cancel = complete_on_cancel
        self.cancelled = False
        self.results = 0

    def cancel(self):
        self.cancelled = True

    def GetOverlappedResult(self, wait):
        assert wait is True
        self.results += 1
        if self.error is not None:
            raise _WinErr(self.error)
        if self.cancelled and not self.complete_on_cancel:
            return 0, _winpipe.ERROR_OPERATION_ABORTED
        n = len(self.data) if self.data else self.written
        return n, (_winpipe.ERROR_OPERATION_ABORTED if self.cancelled else 0)

    def getbuffer(self):
        return self.data


class _FakeWinapi:
    """Scripted ``_winapi``: each ReadFile/WriteFile pops the next item
    (``(ov, err)`` or an exception); each wait pops a result."""

    def __init__(self):
        self.reads = []
        self.writes = []
        self.waits = []
        self.wait_ms = []
        self.written = []
        self.closed = []

    def ReadFile(self, handle, size, overlapped=False):
        assert overlapped is True and size > 0
        item = self.reads.pop(0)
        if isinstance(item, BaseException):
            raise item
        return item

    def WriteFile(self, handle, data, overlapped=False):
        assert overlapped is True
        item = self.writes.pop(0)
        if isinstance(item, BaseException):
            raise item
        ov, err = item
        self.written.append(bytes(data)[: ov.written])
        return item

    def WaitForMultipleObjects(self, handles, wait_all, ms):
        self.wait_ms.append(ms)
        return self.waits.pop(0)

    def CloseHandle(self, handle):
        self.closed.append(handle)


class OverlappedStateMachineTest(unittest.TestCase):
    """PipeStream's overlapped read/write/timeout handling, driven through a
    fake ``_winapi`` (the real one only exists on Windows)."""

    PENDING = _winpipe.ERROR_IO_PENDING

    def setUp(self):
        self.api = _FakeWinapi()
        self.cancel_all = []
        fake_win32 = mock.Mock()
        fake_win32.CancelIoEx.side_effect = lambda h, ov: self.cancel_all.append(h)
        self._patches = [
            mock.patch.dict(sys.modules, {"_winapi": self.api}),
            mock.patch.object(_winpipe, "_api", return_value=fake_win32),
        ]
        for p in self._patches:
            p.start()
        self.stream = _winpipe.PipeStream(42, "\\\\.\\pipe\\nanosb-test")

    def tearDown(self):
        self.stream._handle = None  # the fake handle needs no close
        for p in reversed(self._patches):
            p.stop()

    def test_pending_read_completes(self):
        self.api.reads.append((_FakeOv(b"hello"), self.PENDING))
        self.api.waits.append(_winpipe.WAIT_OBJECT_0)
        self.assertEqual(self.stream.recv(100), b"hello")
        self.assertEqual(self.api.wait_ms, [_winpipe.INFINITE])

    def test_synchronous_read_does_not_wait(self):
        self.api.reads.append((_FakeOv(b"x"), 0))
        self.assertEqual(self.stream.recv(1), b"x")
        self.assertEqual(self.api.wait_ms, [])

    def test_read_timeout_cancels_and_raises(self):
        ov = _FakeOv(b"")
        self.api.reads.append((ov, self.PENDING))
        self.api.waits.append(_winpipe.WAIT_TIMEOUT)
        self.stream.settimeout(1.5)
        with self.assertRaises(socket.timeout):
            self.stream.recv(10)
        self.assertTrue(ov.cancelled)
        self.assertEqual(ov.results, 1)
        self.assertEqual(self.api.wait_ms, [1500])

    def test_read_completed_during_cancel_keeps_data(self):
        ov = _FakeOv(b"late", complete_on_cancel=True)
        self.api.reads.append((ov, self.PENDING))
        self.api.waits.append(_winpipe.WAIT_TIMEOUT)
        self.stream.settimeout(0.1)
        self.assertEqual(self.stream.recv(10), b"late")

    def test_broken_pipe_is_eof(self):
        self.api.reads.append(_WinErr(_winpipe.ERROR_BROKEN_PIPE))
        self.assertEqual(self.stream.recv(10), b"")
        self.api.reads.append((_FakeOv(error=_winpipe.ERROR_BROKEN_PIPE), self.PENDING))
        self.api.waits.append(_winpipe.WAIT_OBJECT_0)
        self.assertEqual(self.stream.recv(10), b"")
        self.api.reads.append(_WinErr(_winpipe.ERROR_PIPE_NOT_CONNECTED))
        self.assertEqual(self.stream.recv(10), b"")

    def test_other_read_errors_raise(self):
        self.api.reads.append(_WinErr(6))
        with self.assertRaises(OSError):
            self.stream.recv(10)

    def test_interrupted_wait_cancels_and_drains(self):
        ov = _FakeOv(b"")
        self.api.reads.append((ov, self.PENDING))
        self.api.waits = []  # pop from empty list -> IndexError inside the wait

        with self.assertRaises(IndexError):
            self.stream.recv(10)
        self.assertTrue(ov.cancelled)
        self.assertEqual(ov.results, 1)

    def test_cancel_after_close_is_eof(self):
        ov = _FakeOv(b"")
        ov.cancelled = True  # CancelIoEx from close() in another thread
        self.api.reads.append((ov, self.PENDING))
        self.api.waits.append(_winpipe.WAIT_OBJECT_0)
        self.stream._closed = True
        self.assertEqual(self.stream.recv(10), b"")

    def test_closed_stream_raises_ebadf(self):
        self.stream._handle = None
        with self.assertRaises(OSError) as ctx:
            self.stream.recv(1)
        self.assertEqual(ctx.exception.errno, errno.EBADF)

    def test_sendall_loops_over_partial_writes(self):
        self.api.writes.append((_FakeOv(written=3), self.PENDING))
        self.api.writes.append((_FakeOv(written=2), 0))
        self.api.waits.append(_winpipe.WAIT_OBJECT_0)
        self.stream.sendall(b"hello")
        self.assertEqual(b"".join(self.api.written), b"hello")

    def test_write_errors(self):
        self.api.writes.append(_WinErr(_winpipe.ERROR_NO_DATA))
        with self.assertRaises(BrokenPipeError):
            self.stream.send(b"x")
        self.api.writes.append((_FakeOv(written=0), self.PENDING))
        self.api.waits.append(_winpipe.WAIT_TIMEOUT)
        self.stream.settimeout(0.5)
        with self.assertRaises(socket.timeout):
            self.stream.send(b"x")
        self.assertEqual(self.stream.send(b""), 0)

    def test_makefile_readline_spans_reads(self):
        self.api.reads.append((_FakeOv(b'{"a":'), 0))
        self.api.reads.append((_FakeOv(b'1}\n{"b"'), 0))
        reader = self.stream.makefile("rb")
        self.assertEqual(reader.readline(), b'{"a":1}\n')

    def test_close_cancels_and_closes_once(self):
        self.stream.close()
        self.stream.close()
        self.assertEqual(self.cancel_all, [42])
        self.assertEqual(self.api.closed, [42])
        self.assertTrue(self.stream._closed)


class DialTest(unittest.TestCase):
    """connect(): endpoint file, flags, busy wait and identity check, with a
    fake ``_winapi``."""

    def setUp(self):
        import tempfile

        self.dir = tempfile.mkdtemp(prefix="nanosb-dial-")
        self.path = os.path.join(self.dir, "helper.sock")
        self.api = mock.Mock()
        self.api.CreateFile.return_value = 99
        self.verified = []
        self._patches = [
            mock.patch.dict(sys.modules, {"_winapi": self.api}),
            mock.patch.object(
                _winpipe, "verify_server_user", side_effect=lambda h, n: self.verified.append((h, n))
            ),
        ]
        for p in self._patches:
            p.start()

    def tearDown(self):
        for p in reversed(self._patches):
            p.stop()
        import shutil

        shutil.rmtree(self.dir, ignore_errors=True)

    def touch(self):
        with open(self.path, "wb"):
            pass

    def test_missing_endpoint_file_never_opens_the_pipe(self):
        with self.assertRaises(FileNotFoundError):
            _winpipe.connect(self.path)
        self.api.CreateFile.assert_not_called()

    def test_opens_with_overlapped_identification_and_verifies(self):
        self.touch()
        stream = _winpipe.connect(self.path)
        try:
            name = windows_pipe_name(self.path)
            args = self.api.CreateFile.call_args[0]
            self.assertEqual(args[0], name)
            self.assertEqual(args[1], _winpipe.GENERIC_READ | _winpipe.GENERIC_WRITE)
            self.assertEqual(args[4], _winpipe.OPEN_EXISTING)
            self.assertEqual(
                args[5],
                _winpipe.FILE_FLAG_OVERLAPPED
                | _winpipe.SECURITY_SQOS_PRESENT
                | _winpipe.SECURITY_IDENTIFICATION,
            )
            self.assertEqual(self.verified, [(99, name)])
            self.assertEqual(stream.name, name)
        finally:
            stream._handle = None

    def test_busy_pipe_waits_then_connects(self):
        self.touch()
        self.api.CreateFile.side_effect = [_WinErr(_winpipe.ERROR_PIPE_BUSY), 77]
        stream = _winpipe.connect(self.path)
        stream._handle = None
        self.assertEqual(self.api.WaitNamedPipe.call_count, 1)
        self.assertEqual(self.verified[0][0], 77)

    def test_busy_pipe_times_out(self):
        self.touch()
        self.api.CreateFile.side_effect = _WinErr(_winpipe.ERROR_PIPE_BUSY)
        with self.assertRaises(TimeoutError):
            _winpipe.connect(self.path, busy_wait_secs=0.05)

    def test_identity_failure_closes_the_handle(self):
        self.touch()
        _winpipe.verify_server_user.side_effect = PermissionError(errno.EACCES, "foreign")
        with self.assertRaises(PermissionError):
            _winpipe.connect(self.path)
        self.api.CloseHandle.assert_called_once_with(99)

    def test_other_open_errors_propagate(self):
        self.touch()
        self.api.CreateFile.side_effect = FileNotFoundError(errno.ENOENT, "gone")
        with self.assertRaises(FileNotFoundError):
            _winpipe.connect(self.path)
        self.assertEqual(self.verified, [])


if __name__ == "__main__":
    unittest.main()
