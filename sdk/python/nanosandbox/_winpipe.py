"""Windows named-pipe transport (docs/protocol/protocol.md section 2.1).

On Windows a helper endpoint path (``helper.sock``, the ``--socket`` of
``nanosb-runtime serve``, the path printed by ``nanosb-conformance``) names a
named pipe instead of a Unix socket. This module

* maps an endpoint path to its pipe name (:func:`windows_pipe_name`; pure
  Python, usable and tested on every OS),
* dials the pipe with overlapped I/O and checks that the server runs as the
  same Windows user before any byte is written (:func:`connect`), and
* wraps the handle in a small socket-like object (:class:`PipeStream`) so the
  rest of the SDK is transport-agnostic.

:class:`PipeListener` is the server side, used by the SDK's own tests (an
in-process fake helper) on Windows.

Only :func:`windows_pipe_name` and the pure helpers work off Windows; the rest
needs ``_winapi`` and ``ctypes.WinDLL``.
"""

from __future__ import annotations

import errno
import hashlib
import io
import math
import ntpath
import os
import re
import socket
import threading
import time
from typing import Any, Callable, List, Optional, Union

PIPE_PREFIX = "\\\\.\\pipe\\nanosb-"

# Win32 constants (numeric, so they do not depend on what _winapi exports).
GENERIC_READ = 0x80000000
GENERIC_WRITE = 0x40000000
OPEN_EXISTING = 3
FILE_FLAG_OVERLAPPED = 0x40000000
FILE_FLAG_FIRST_PIPE_INSTANCE = 0x00080000
SECURITY_SQOS_PRESENT = 0x00100000
SECURITY_IDENTIFICATION = 0x00010000  # SecurityIdentification << 16
PIPE_ACCESS_DUPLEX = 0x00000003
PIPE_TYPE_BYTE = 0x00000000
PIPE_READMODE_BYTE = 0x00000000
PIPE_WAIT = 0x00000000
PIPE_REJECT_REMOTE_CLIENTS = 0x00000008
PIPE_UNLIMITED_INSTANCES = 255
PIPE_BUFFER = 64 * 1024
INFINITE = 0xFFFFFFFF
WAIT_OBJECT_0 = 0x00000000
WAIT_TIMEOUT = 0x00000102

ERROR_FILE_NOT_FOUND = 2
ERROR_ACCESS_DENIED = 5
ERROR_BROKEN_PIPE = 109
ERROR_PIPE_BUSY = 231
ERROR_NO_DATA = 232
ERROR_PIPE_NOT_CONNECTED = 233
ERROR_PIPE_CONNECTED = 535
ERROR_OPERATION_ABORTED = 995
ERROR_IO_PENDING = 997

PROCESS_QUERY_LIMITED_INFORMATION = 0x1000
TOKEN_QUERY = 0x0008
TOKEN_USER_CLASS = 1  # TOKEN_INFORMATION_CLASS::TokenUser
SE_KERNEL_OBJECT = 6
OWNER_SECURITY_INFORMATION = 0x00000001

#: How long :func:`connect` waits while every pipe instance is busy.
CONNECT_BUSY_WAIT_SECS = 5.0

_EOF_ERRORS = (ERROR_BROKEN_PIPE, ERROR_PIPE_NOT_CONNECTED, ERROR_NO_DATA)
_SURROGATES = re.compile("[\ud800-\udfff]")

PathArg = Union[str, bytes, "os.PathLike[str]", "os.PathLike[bytes]"]


# --------------------------------------------------------------------------
# Pipe name (pure Python, every OS)
# --------------------------------------------------------------------------


def _as_text(path: PathArg) -> str:
    p = os.fspath(path)
    if isinstance(p, bytes):
        p = os.fsdecode(p)
    return p


def _is_absolute(path: str) -> bool:
    """Spec 2.1 step 1: after reading ``/`` as ``\\``, absolute paths start
    with ``\\\\`` (UNC, ``\\\\?\\``, ``\\\\.\\``) or with ``X:\\``."""
    s = path.replace("/", "\\")
    if s.startswith("\\\\"):
        return True
    return (
        len(s) >= 3
        and s[0].isascii()
        and s[0].isalpha()
        and s[1] == ":"
        and s[2] == "\\"
    )


def _full_path(path: str, cwd: Optional[str]) -> str:
    """Resolves a relative path like ``GetFullPathNameW``.

    With ``cwd`` given (tests, or any OS other than Windows) the resolution is
    emulated with ``ntpath``: ``helper.sock`` joins ``cwd``, ``\\x`` takes
    the drive of ``cwd``, ``C:x`` joins ``cwd`` when it is on that drive."""
    if cwd is None and os.name == "nt":
        try:
            import nt  # type: ignore[import-not-found]

            return nt._getfullpathname(path)  # GetFullPathNameW
        except (ImportError, AttributeError, OSError):
            return ntpath.abspath(path)
    base = cwd if cwd is not None else os.getcwd()
    return ntpath.normpath(ntpath.join(base, path))


def normalize_endpoint_path(path: PathArg, cwd: Optional[str] = None) -> str:
    """The string whose SHA-256 names the pipe (spec 2.1 steps 1-4).

    Absolute paths are used verbatim (no ``.``/``..`` collapsing); only
    relative paths are resolved against the current directory (``cwd``
    overrides it; see :func:`_full_path`)."""
    s = _as_text(path)
    if not _is_absolute(s):
        s = _full_path(s, cwd)
    # Rust's to_string_lossy: unpaired surrogates become U+FFFD.
    s = _SURROGATES.sub("\ufffd", s)
    s = s.replace("/", "\\")
    if s.startswith("\\\\?\\UNC\\"):
        s = "\\\\" + s[len("\\\\?\\UNC\\"):]
    elif s.startswith("\\\\?\\"):
        s = s[len("\\\\?\\"):]
    # str.lower is the Unicode default full lowercase mapping (final sigma,
    # U+0130 -> i + U+0307), the same as Rust's str::to_lowercase.
    return s.lower()


def windows_pipe_name(path: PathArg, cwd: Optional[str] = None) -> str:
    """The named pipe ``\\\\.\\pipe\\nanosb-<h>`` for an endpoint path.

    ``<h>`` is the first 16 hex characters of the SHA-256 of the UTF-8
    normalised path (docs/protocol/protocol.md section 2.1). Pure Python:
    works on every OS. ``cwd`` overrides the directory a relative path is
    resolved against (by default the process's current directory)."""
    norm = normalize_endpoint_path(path, cwd)
    digest = hashlib.sha256(norm.encode("utf-8")).hexdigest()
    return PIPE_PREFIX + digest[:16]


# --------------------------------------------------------------------------
# Server identity check (steps 1-3)
# --------------------------------------------------------------------------


def judge_server(
    me: Any,
    token_user: Any,
    token_error: Optional[BaseException],
    owner: Callable[[], Any],
    pipe: str,
    equal: Callable[[Any, Any], bool],
) -> None:
    """The decision of the identity check, free of OS calls.

    1. The server token lookup succeeded (``token_error`` is ``None``):
       accept iff ``token_user`` equals ``me``.
    2. It failed with ``ERROR_ACCESS_DENIED``: accept iff the pipe owner
       (``owner()``) equals ``me``.
    3. Anything else (or a failing ``owner()``) rejects.

    Rejection raises :class:`PermissionError` naming ``pipe``."""

    def denied(why: object) -> PermissionError:
        return PermissionError(
            errno.EACCES, f"cannot verify the server of named pipe {pipe}: {why}"
        )

    def foreign() -> PermissionError:
        return PermissionError(errno.EACCES, f"named pipe {pipe} is served by another user")

    if token_error is None:
        if not equal(me, token_user):
            raise foreign()
        return
    if getattr(token_error, "winerror", None) == ERROR_ACCESS_DENIED:
        try:
            sid = owner()
        except OSError as e:
            raise denied(e) from None
        if not equal(me, sid):
            raise foreign()
        return
    raise denied(token_error)


class _Win32:
    """ctypes bindings (64-bit safe: every handle/pointer is ``c_void_p``)."""

    def __init__(self) -> None:
        import ctypes
        from ctypes import wintypes

        self.ctypes = ctypes
        HANDLE = ctypes.c_void_p
        PSID = ctypes.c_void_p
        BOOL = wintypes.BOOL
        DWORD = wintypes.DWORD
        self.HANDLE = HANDLE
        self.DWORD = DWORD
        self.ULONG = wintypes.ULONG

        k32 = ctypes.WinDLL("kernel32", use_last_error=True)
        adv = ctypes.WinDLL("advapi32", use_last_error=True)

        def bind(dll: Any, name: str, restype: Any, *argtypes: Any) -> Any:
            fn = getattr(dll, name)
            fn.restype = restype
            fn.argtypes = list(argtypes)
            return fn

        self.GetCurrentProcess = bind(k32, "GetCurrentProcess", HANDLE)
        self.CloseHandle = bind(k32, "CloseHandle", BOOL, HANDLE)
        self.LocalFree = bind(k32, "LocalFree", ctypes.c_void_p, ctypes.c_void_p)
        self.CancelIoEx = bind(k32, "CancelIoEx", BOOL, HANDLE, ctypes.c_void_p)
        self.GetNamedPipeServerProcessId = bind(
            k32, "GetNamedPipeServerProcessId", BOOL, HANDLE, ctypes.POINTER(wintypes.ULONG)
        )
        self.OpenProcess = bind(k32, "OpenProcess", HANDLE, DWORD, BOOL, DWORD)
        self.OpenProcessToken = bind(
            adv, "OpenProcessToken", BOOL, HANDLE, DWORD, ctypes.POINTER(HANDLE)
        )
        self.GetTokenInformation = bind(
            adv,
            "GetTokenInformation",
            BOOL,
            HANDLE,
            ctypes.c_int,
            ctypes.c_void_p,
            DWORD,
            ctypes.POINTER(DWORD),
        )
        self.EqualSid = bind(adv, "EqualSid", BOOL, PSID, PSID)
        self.GetSecurityInfo = bind(
            adv,
            "GetSecurityInfo",
            DWORD,
            HANDLE,
            ctypes.c_int,
            DWORD,
            ctypes.POINTER(ctypes.c_void_p),
            ctypes.POINTER(ctypes.c_void_p),
            ctypes.POINTER(ctypes.c_void_p),
            ctypes.POINTER(ctypes.c_void_p),
            ctypes.POINTER(ctypes.c_void_p),
        )

    def last_error(self) -> OSError:
        code = self.ctypes.get_last_error()
        return self.ctypes.WinError(code)

    def token_user(self, process: Any) -> Any:
        """``TOKEN_USER`` of ``process`` as an 8-byte aligned buffer."""
        ctypes = self.ctypes
        token = self.HANDLE()
        if not self.OpenProcessToken(process, TOKEN_QUERY, ctypes.byref(token)):
            raise self.last_error()
        try:
            size = self.DWORD(0)
            self.GetTokenInformation(token, TOKEN_USER_CLASS, None, 0, ctypes.byref(size))
            if size.value == 0:
                raise self.last_error()
            buf = (ctypes.c_uint64 * ((size.value + 7) // 8))()
            if not self.GetTokenInformation(
                token, TOKEN_USER_CLASS, buf, size, ctypes.byref(size)
            ):
                raise self.last_error()
            return buf
        finally:
            self.CloseHandle(token)

    def sid_of(self, token_user_buf: Any) -> int:
        """``TOKEN_USER.User.Sid`` (the first pointer of the struct)."""
        ctypes = self.ctypes
        return ctypes.cast(token_user_buf, ctypes.POINTER(ctypes.c_void_p))[0]

    def server_token_user(self, pipe_handle: int) -> Any:
        ctypes = self.ctypes
        pid = self.ULONG(0)
        if not self.GetNamedPipeServerProcessId(pipe_handle, ctypes.byref(pid)):
            raise self.last_error()
        process = self.OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, False, pid.value)
        if not process:
            raise self.last_error()
        try:
            return self.token_user(process)
        finally:
            self.CloseHandle(process)

    def pipe_owner(self, pipe_handle: int, keep: List[int]) -> int:
        """Owner SID of the pipe; the security descriptor holding it is
        appended to ``keep`` and must be ``LocalFree``d by the caller."""
        ctypes = self.ctypes
        sid = ctypes.c_void_p()
        sd = ctypes.c_void_p()
        rc = self.GetSecurityInfo(
            pipe_handle,
            SE_KERNEL_OBJECT,
            OWNER_SECURITY_INFORMATION,
            ctypes.byref(sid),
            None,
            None,
            None,
            ctypes.byref(sd),
        )
        if rc != 0:
            raise ctypes.WinError(rc)
        if sd.value:
            keep.append(sd.value)
        if not sid.value:
            raise OSError(errno.EACCES, "object has no owner")
        return sid.value


_API: Optional[_Win32] = None
_API_LOCK = threading.Lock()


def _api() -> _Win32:
    global _API
    with _API_LOCK:
        if _API is None:
            _API = _Win32()
        return _API


def verify_server_user(pipe_handle: int, pipe: str) -> None:
    """Steps 1-3 of the server identity check on a connected client handle.

    Raises :class:`PermissionError` naming ``pipe`` unless the server runs as
    the current token user (or, when its token cannot be read for lack of
    access, the pipe is owned by the current token user)."""
    api = _api()
    me_buf = api.token_user(api.GetCurrentProcess())
    me = api.sid_of(me_buf)
    server_buf = None
    token_error: Optional[BaseException] = None
    try:
        server_buf = api.server_token_user(pipe_handle)
    except OSError as e:
        token_error = e
    descriptors: List[int] = []
    try:
        judge_server(
            me,
            api.sid_of(server_buf) if server_buf is not None else None,
            token_error,
            lambda: api.pipe_owner(pipe_handle, descriptors),
            pipe,
            lambda a, b: bool(api.EqualSid(a, b)),
        )
    finally:
        for sd in descriptors:
            api.LocalFree(sd)
        # Keep the buffers alive until EqualSid has run.
        del me_buf, server_buf


# --------------------------------------------------------------------------
# Overlapped I/O on a pipe handle
# --------------------------------------------------------------------------


def _timeout_ms(timeout: Optional[float]) -> int:
    if timeout is None:
        return INFINITE
    if timeout <= 0:
        return 0
    return int(min(max(math.ceil(timeout * 1000.0), 1), INFINITE - 1))


def _wait(ov: Any, timeout: Optional[float]) -> bool:
    """Waits for a pending overlapped operation; on timeout (or any error,
    including KeyboardInterrupt) cancels it. Always waits for the final
    completion so the OVERLAPPED is never left in flight. Returns whether
    the wait timed out."""
    import _winapi  # type: ignore[import-not-found]

    timed_out = False
    try:
        res = _winapi.WaitForMultipleObjects([ov.event], False, _timeout_ms(timeout))
        if res == WAIT_TIMEOUT:
            timed_out = True
            _cancel(ov)
        elif res != WAIT_OBJECT_0:
            _cancel(ov)
    except BaseException:
        _cancel(ov)
        try:
            ov.GetOverlappedResult(True)
        except OSError:
            pass
        raise
    return timed_out


def _cancel(ov: Any) -> None:
    try:
        ov.cancel()
    except OSError:
        pass


def _winerror(e: BaseException) -> Optional[int]:
    return getattr(e, "winerror", None)


class PipeStream:
    """A connected named-pipe handle with the socket subset the SDK uses:
    ``recv``/``recv_into``/``send``/``sendall``/``makefile``/``settimeout``/
    ``gettimeout``/``close``. All I/O is overlapped, so one thread may read
    while another writes. An expired timeout raises :class:`socket.timeout`
    like a socket."""

    def __init__(self, handle: int, name: str, server: bool = False) -> None:
        self._handle: Optional[int] = handle
        self.name = name
        self._server = server
        self._timeout: Optional[float] = None
        self._lock = threading.Lock()
        self._closed = False

    # socket-like API ----------------------------------------------------
    def settimeout(self, timeout: Optional[float]) -> None:
        if timeout is not None:
            timeout = float(timeout)
            if timeout < 0:
                raise ValueError("Timeout value out of range")
        self._timeout = timeout

    def gettimeout(self) -> Optional[float]:
        return self._timeout

    def setblocking(self, flag: bool) -> None:
        self.settimeout(None if flag else 0.0)

    def _h(self) -> int:
        h = self._handle
        if h is None:
            raise OSError(errno.EBADF, os.strerror(errno.EBADF))
        return h

    def recv(self, bufsize: int) -> bytes:
        """Reads up to ``bufsize`` bytes; ``b""`` at end of stream."""
        import _winapi  # type: ignore[import-not-found]

        if bufsize <= 0:
            return b""
        h = self._h()
        try:
            ov, err = _winapi.ReadFile(h, min(bufsize, PIPE_BUFFER), overlapped=True)
        except OSError as e:
            if _winerror(e) in _EOF_ERRORS:
                return b""
            raise
        timed_out = False
        if err == ERROR_IO_PENDING:
            timed_out = _wait(ov, self._timeout)
        try:
            n, err = ov.GetOverlappedResult(True)
        except OSError as e:
            if _winerror(e) in _EOF_ERRORS:
                return b""
            raise
        if err == ERROR_OPERATION_ABORTED:
            if n > 0:
                return bytes(ov.getbuffer())
            if timed_out:
                raise socket.timeout("timed out")
            if self._closed:
                return b""
            raise OSError(errno.ECANCELED, "named pipe read was cancelled")
        # n == 0 on success: end of stream (as the reference implementation).
        return bytes(ov.getbuffer()) if n else b""

    def recv_into(self, buffer: Any, nbytes: int = 0) -> int:
        view = memoryview(buffer).cast("B")
        want = nbytes or len(view)
        data = self.recv(want)
        view[: len(data)] = data
        return len(data)

    def send(self, data: Any) -> int:
        """Writes some of ``data``; returns the number of bytes written."""
        import _winapi  # type: ignore[import-not-found]

        data = bytes(data)
        if not data:
            return 0
        h = self._h()
        try:
            ov, err = _winapi.WriteFile(h, data, overlapped=True)
        except OSError as e:
            if _winerror(e) in _EOF_ERRORS:
                raise BrokenPipeError(errno.EPIPE, f"named pipe {self.name} is closed") from None
            raise
        timed_out = False
        if err == ERROR_IO_PENDING:
            timed_out = _wait(ov, self._timeout)
        try:
            n, err = ov.GetOverlappedResult(True)
        except OSError as e:
            if _winerror(e) in _EOF_ERRORS:
                raise BrokenPipeError(errno.EPIPE, f"named pipe {self.name} is closed") from None
            raise
        if err == ERROR_OPERATION_ABORTED:
            if n > 0:
                return n
            if timed_out:
                raise socket.timeout("timed out")
            raise BrokenPipeError(errno.EPIPE, f"named pipe {self.name} is closed")
        return n

    def sendall(self, data: Any) -> None:
        view = memoryview(bytes(data))
        while view:
            n = self.send(view)
            view = view[n:]

    def makefile(self, mode: str = "rb", buffering: Optional[int] = None, **_: Any) -> Any:
        if "b" not in mode:
            raise ValueError("PipeStream.makefile supports binary modes only")
        reading = "r" in mode
        writing = "w" in mode
        raw = _PipeRawIO(self, reading, writing)
        size = buffering if buffering and buffering > 0 else io.DEFAULT_BUFFER_SIZE
        if reading and writing:
            return io.BufferedRWPair(raw, raw, size)
        if reading:
            return io.BufferedReader(raw, size)
        return io.BufferedWriter(raw, size)

    def shutdown(self, how: int) -> None:
        """Named pipes cannot half-close; ``SHUT_WR``/``SHUT_RDWR`` cancel
        pending I/O and close the handle."""
        if how != socket.SHUT_RD:
            self.close()

    def close(self) -> None:
        with self._lock:
            h, self._handle = self._handle, None
            self._closed = True
        if h is None:
            return
        import _winapi  # type: ignore[import-not-found]

        try:
            # Wake a reader blocked in another thread (attach sessions).
            _api().CancelIoEx(h, None)
        except Exception:  # noqa: BLE001 - best effort
            pass
        try:
            _winapi.CloseHandle(h)
        except OSError:
            pass

    def fileno(self) -> int:
        return self._h()

    def __enter__(self) -> "PipeStream":
        return self

    def __exit__(self, *exc: Any) -> None:
        self.close()

    def __del__(self) -> None:
        try:
            self.close()
        except Exception:  # noqa: BLE001
            pass


class _PipeRawIO(io.RawIOBase):
    """RawIOBase over a :class:`PipeStream` for ``makefile``. Closing it does
    not close the pipe (like ``socket.makefile``)."""

    def __init__(self, stream: PipeStream, reading: bool, writing: bool) -> None:
        super().__init__()
        self._stream = stream
        self._reading = reading
        self._writing = writing

    def readable(self) -> bool:
        return self._reading

    def writable(self) -> bool:
        return self._writing

    def readinto(self, b: Any) -> int:
        return self._stream.recv_into(b)

    def write(self, b: Any) -> int:
        return self._stream.send(b)


def connect(path: PathArg, busy_wait_secs: float = CONNECT_BUSY_WAIT_SECS) -> PipeStream:
    """Dials the named pipe of endpoint ``path`` (spec 2.1).

    * No file at ``path`` -> :class:`FileNotFoundError` (like the ``ENOENT``
      of a Unix socket), without opening the pipe.
    * Opens with ``FILE_FLAG_OVERLAPPED | SECURITY_SQOS_PRESENT |
      SECURITY_IDENTIFICATION``; while every instance is busy
      (``ERROR_PIPE_BUSY``) waits with ``WaitNamedPipeW`` for up to
      ``busy_wait_secs`` in total, then raises :class:`TimeoutError`.
    * Verifies the server runs as the current user before returning
      (:func:`verify_server_user`); otherwise :class:`PermissionError`.
    """
    p = _as_text(path)
    if not os.path.exists(p):
        raise FileNotFoundError(errno.ENOENT, os.strerror(errno.ENOENT), p)
    import _winapi  # type: ignore[import-not-found]

    name = windows_pipe_name(p)
    deadline = time.monotonic() + busy_wait_secs
    flags = FILE_FLAG_OVERLAPPED | SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION
    while True:
        try:
            handle = _winapi.CreateFile(
                name, GENERIC_READ | GENERIC_WRITE, 0, 0, OPEN_EXISTING, flags, 0
            )
        except OSError as e:
            if _winerror(e) != ERROR_PIPE_BUSY:
                raise
            left = deadline - time.monotonic()
            if left <= 0:
                raise TimeoutError(
                    errno.ETIMEDOUT, f"all instances of named pipe {name} stayed busy"
                ) from None
            try:
                # Returns early when an instance frees up; a failure here is
                # re-evaluated by the next CreateFile.
                _winapi.WaitNamedPipe(name, max(1, int(left * 1000)))
            except OSError:
                pass
            continue
        try:
            verify_server_user(handle, name)
        except BaseException:
            _winapi.CloseHandle(handle)
            raise
        return PipeStream(handle, name)


class PipeListener:
    """Server side of an endpoint: creates the pipe (byte mode, overlapped,
    remote clients rejected), then the endpoint file at ``path``; removes the
    file on :meth:`close`. Mirrors the socket API the SDK tests use:
    :meth:`settimeout`, :meth:`accept` -> ``(PipeStream, None)``.

    The pipe gets the default security descriptor (owner: the creating
    token's default owner), which is enough for in-process test servers: the
    client's identity check step 1 (server process token user) passes."""

    def __init__(self, path: PathArg) -> None:
        self.path = _as_text(path)
        self.name = windows_pipe_name(self.path)
        self._timeout: Optional[float] = None
        self._lock = threading.Lock()
        self._closed = False
        self._pending: Optional[int] = self._create(first=True)
        with open(self.path, "wb"):
            pass

    def _create(self, first: bool) -> int:
        import _winapi  # type: ignore[import-not-found]

        mode = PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED
        if first:
            mode |= FILE_FLAG_FIRST_PIPE_INSTANCE
        return _winapi.CreateNamedPipe(
            self.name,
            mode,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            PIPE_UNLIMITED_INSTANCES,
            PIPE_BUFFER,
            PIPE_BUFFER,
            0,
            0,
        )

    def settimeout(self, timeout: Optional[float]) -> None:
        self._timeout = timeout

    def accept(self) -> Any:
        """Waits for a client on the listening instance (at most the
        timeout; then :class:`socket.timeout`). The next instance is created
        before the connection is handed out, so clients never find the pipe
        without a listener (they see ``ERROR_PIPE_BUSY`` and wait)."""
        import _winapi  # type: ignore[import-not-found]

        with self._lock:
            h = self._pending
        if self._closed or h is None:
            raise OSError(errno.EBADF, "listener is closed")
        connected = False
        try:
            ov = _winapi.ConnectNamedPipe(h, overlapped=True)
        except OSError as e:
            if _winerror(e) != ERROR_NO_DATA:  # client came and went: EOF later
                raise
            connected = True
        if not connected:
            timed_out = _wait(ov, self._timeout)
            try:
                _, err = ov.GetOverlappedResult(True)
            except OSError as e:
                if _winerror(e) not in (ERROR_NO_DATA, ERROR_PIPE_CONNECTED):
                    raise
                err = 0
            if err == ERROR_OPERATION_ABORTED:
                if self._closed:
                    raise OSError(errno.EBADF, "listener is closed")
                if timed_out:
                    raise socket.timeout("timed out")
                raise OSError(errno.ECANCELED, "accept was cancelled")
        with self._lock:
            if self._closed:
                _winapi.CloseHandle(h)
                raise OSError(errno.EBADF, "listener is closed")
            self._pending = self._create(first=False)
        return PipeStream(h, self.name, server=True), None

    def close(self) -> None:
        import _winapi  # type: ignore[import-not-found]

        with self._lock:
            if self._closed:
                return
            self._closed = True
            h, self._pending = self._pending, None
        try:
            os.remove(self.path)
        except OSError:
            pass
        if h is not None:
            try:
                _api().CancelIoEx(h, None)
            except Exception:  # noqa: BLE001
                pass
            try:
                _winapi.CloseHandle(h)
            except OSError:
                pass
