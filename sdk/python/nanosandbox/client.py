"""Protocol client for the nanosandbox helper (nanosb-protocol 1.0.0 / 1.1.0).

Transport: a Unix stream socket on macOS/Linux; on Windows the same endpoint
path names a named pipe (docs/protocol/protocol.md section 2.1), dialled by
``nanosandbox._winpipe``.
"""

from __future__ import annotations

import base64
import contextlib
import datetime
import errno
import json
import os
import socket
import threading
import time
from collections import deque
from dataclasses import dataclass, field
from typing import Any, Callable, Deque, Dict, List, Optional

from .runtime import _sdk_version

#: Oldest protocol version this client speaks (offered as ``protocol_min``).
PROTOCOL_MIN = "1.0.0"
#: Newest protocol version this client speaks (offered as ``protocol_max``).
#: ``1.1.0`` only lets ``hello_ok`` carry the ``docker``/``docker_bridge``
#: capabilities.
PROTOCOL_MAX = "1.1.0"
#: Every version a ``hello_ok`` may answer.
SUPPORTED_PROTOCOLS = ("1.0.0", "1.1.0")
#: The newest protocol version this client speaks.
PROTOCOL_VERSION = PROTOCOL_MAX
CLIENT_NAME = "nanosandbox-python"


class NanosbError(Exception):
    """A structured error returned by the helper."""

    def __init__(self, code: str, message: str) -> None:
        super().__init__(f"{code}: {message}")
        self.code = code
        self.message = message

    def is_not_found(self) -> bool:
        return self.code == "not_found"


def _b64(data: bytes) -> str:
    return base64.b64encode(data).decode("ascii")


def _unb64(text: str) -> bytes:
    return base64.b64decode(text)


def dial(path: Any) -> Any:
    """Opens a raw connection to the endpoint ``path``.

    macOS/Linux: a Unix stream socket. Windows: the named pipe the path maps
    to (``nanosandbox._winpipe.connect``: overlapped I/O, server identity
    check). Either way the result has the socket methods the SDK uses
    (``sendall``, ``makefile``, ``settimeout``, ``close``). A missing endpoint
    raises :class:`FileNotFoundError` on every OS."""
    if os.name == "nt":
        from . import _winpipe

        return _winpipe.connect(path)
    sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    try:
        sock.connect(os.fspath(path))
    except BaseException:
        sock.close()
        raise
    return sock


class _Conn:
    """One negotiated connection (dial -> hello -> request -> response)."""

    def __init__(self, path: Any, client_name: str = CLIENT_NAME) -> None:
        self._sock = dial(path)
        try:
            self._reader = self._sock.makefile("rb")
            self.hello = self._handshake(client_name)
        except BaseException:
            self._sock.close()
            raise
        #: The protocol version the helper negotiated (``"1.0.0"``/``"1.1.0"``).
        self.protocol: str = self.hello["protocol"]

    def _handshake(self, client_name: str) -> Dict[str, Any]:
        self.send(
            {
                "type": "hello",
                "client": client_name,
                "sdk_version": _sdk_version(),
                "protocol_min": PROTOCOL_MIN,
                "protocol_max": PROTOCOL_MAX,
                "accept_unknown_capabilities": True,
            }
        )
        resp = self.recv()
        if resp.get("type") != "hello_ok":
            raise NanosbError(resp.get("code", "internal"), resp.get("message", "bad handshake"))
        if resp.get("protocol") not in SUPPORTED_PROTOCOLS:
            raise NanosbError(
                "incompatible_version",
                f"helper speaks {resp.get('protocol')}, client needs "
                f"{PROTOCOL_MIN}..{PROTOCOL_MAX}",
            )
        return resp

    def send(self, message: Dict[str, Any]) -> None:
        line = json.dumps(message, separators=(",", ":")) + "\n"
        self._sock.sendall(line.encode("utf-8"))

    def recv(self) -> Dict[str, Any]:
        line = self._reader.readline()
        if not line:
            raise NanosbError("transport", "connection closed")
        return json.loads(line.decode("utf-8"))

    def recv_within(self, seconds: float) -> Dict[str, Any]:
        """``recv()`` of a connection that is given up when nothing comes in time."""
        self._sock.settimeout(seconds)
        try:
            return self.recv()
        finally:
            self._sock.settimeout(None)

    def call(self, message: Dict[str, Any]) -> Dict[str, Any]:
        self.send(message)
        return self.next_frame()

    def next_frame(self) -> Dict[str, Any]:
        """The next frame; an ``error`` frame is raised."""
        resp = self.recv()
        if resp.get("type") == "error":
            raise NanosbError(resp.get("code", "internal"), resp.get("message", ""))
        return resp

    def close(self) -> None:
        # First end a read that is under way in another thread: the reader's
        # close waits for it.
        try:
            self._sock.shutdown(socket.SHUT_RDWR)
        except OSError:
            pass  # not connected any more
        try:
            self._reader.close()
        finally:
            self._sock.close()

    def __enter__(self) -> "_Conn":
        return self

    def __exit__(self, *exc: Any) -> None:
        self.close()


@dataclass
class SandboxBuilder:
    """Fluent builder for a sandbox creation spec."""

    image: str
    name: Optional[str] = None
    cpus: Optional[int] = None
    memory_mb: Optional[int] = None
    env: Dict[str, str] = field(default_factory=dict)
    mounts: List[Dict[str, Any]] = field(default_factory=list)
    network: Dict[str, Any] = field(default_factory=dict)
    workdir: Optional[str] = None
    timeout_secs: Optional[int] = None
    user: Optional[str] = None
    home: Optional[str] = None
    command: Optional[str] = None
    command_args: List[str] = field(default_factory=list)
    labels: Dict[str, str] = field(default_factory=dict)
    ephemeral: bool = False
    replace: bool = False
    _detached: bool = True
    _hostname: Optional[str] = None
    _secret_env: Dict[str, str] = field(default_factory=dict)

    # Setting `detached`, `hostname` or `secret_env` directly counts like
    # calling the method of that name.
    def __setattr__(self, name: str, value: Any) -> None:
        private = name in ("detached", "hostname", "secret_env")
        super().__setattr__(f"_{name}" if private else name, value)

    def with_name(self, name: str) -> "SandboxBuilder":
        self.name = name
        return self

    def with_resources(self, cpus: int, memory_mb: int) -> "SandboxBuilder":
        self.cpus = cpus
        self.memory_mb = memory_mb
        return self

    def with_env(self, key: str, value: str) -> "SandboxBuilder":
        self.env[key] = value
        return self

    def with_label(self, key: str, value: str) -> "SandboxBuilder":
        self.labels[key] = value
        return self

    def mount(self, host_path: str, guest_path: str, readonly: bool = False) -> "SandboxBuilder":
        self.mounts.append(
            {
                "host_path": host_path,
                "guest_path": guest_path,
                "readonly": readonly,
                "mount_type": "virtiofs",
            }
        )
        return self

    def publish_tcp(self, host_port: int, guest_port: int) -> "SandboxBuilder":
        self.network.setdefault("enabled", True)
        self.network.setdefault("publish", []).append(
            {"host_port": host_port, "container_port": guest_port, "protocol": "tcp"}
        )
        return self

    def publish_udp(self, host_port: int, guest_port: int) -> "SandboxBuilder":
        self.network.setdefault("enabled", True)
        self.network.setdefault("publish", []).append(
            {"host_port": host_port, "container_port": guest_port, "protocol": "udp"}
        )
        return self

    def detached(self, detached: bool) -> "SandboxBuilder":
        self._detached = detached
        return self

    def hostname(self, hostname: str) -> "SandboxBuilder":
        self._hostname = hostname
        return self

    def mount_file(self, host_path: str, guest_path: str) -> "SandboxBuilder":
        self.mounts.append(
            {
                "host_path": host_path,
                "guest_path": guest_path,
                "readonly": False,
                "mount_type": "virtiofs",
                "file": True,
            }
        )
        return self

    def mount_tmpfs(self, guest_path: str) -> "SandboxBuilder":
        self.mounts.append(
            {
                "host_path": "",
                "guest_path": guest_path,
                "readonly": False,
                "mount_type": "tmpfs",
                "tmpfs": True,
            }
        )
        return self

    def mount_volume(self, volume: str, guest_path: str, readonly: bool = False) -> "SandboxBuilder":
        """Attach the shared volume with this name (``VolumeBuilder.shared``)."""
        self.mounts.append({"volume": volume, "guest_path": guest_path, "readonly": readonly})
        return self

    def mount_options(self, options: List[str]) -> "SandboxBuilder":
        if self.mounts:
            self.mounts[-1]["options"] = list(options)
        return self

    def mount_owner(self, uid: int, gid: int) -> "SandboxBuilder":
        if self.mounts:
            self.mounts[-1]["uid"] = uid
            self.mounts[-1]["gid"] = gid
        return self

    def secret_env(self, key: str, secret_key: str) -> "SandboxBuilder":
        self._secret_env[key] = secret_key
        return self

    def build(self) -> Dict[str, Any]:
        spec: Dict[str, Any] = {"image": self.image, "detached": self._detached}
        for key in ("name", "cpus", "memory_mb", "workdir", "timeout_secs", "user", "home", "command"):
            value = getattr(self, key)
            if value is not None:
                spec[key] = value
        if self._hostname is not None:
            spec["hostname"] = self._hostname
        if self.env:
            spec["env"] = self.env
        if self.mounts:
            spec["mounts"] = self.mounts
        if self.network:
            spec["network"] = self.network
        if self.command_args:
            spec["command_args"] = self.command_args
        if self.labels:
            spec["labels"] = self.labels
        if self.ephemeral:
            spec["ephemeral"] = True
        if self.replace:
            spec["replace"] = True
        if self._secret_env:
            spec["secret_env"] = self._secret_env
        return spec


@dataclass(init=False)
class VolumeBuilder:
    """Fluent builder for a volume creation spec."""

    name: str
    dir: Optional[str]
    _disk_image: Optional[str]
    _fstype: Optional[str]
    quota_bytes: Optional[int]
    _managed: bool

    # Written out: fields cannot have the names of the methods below.
    def __init__(
        self,
        name: str,
        dir: Optional[str] = None,
        disk_image: Optional[str] = None,
        fstype: Optional[str] = None,
        quota_bytes: Optional[int] = None,
    ) -> None:
        self.name = name
        self.dir = dir
        self._disk_image = disk_image
        self._fstype = fstype
        self.quota_bytes = quota_bytes
        self._managed = False

    @classmethod
    def shared(cls, name: str, bytes: int) -> "VolumeBuilder":
        """A shared volume with a disk of ``bytes`` (whole MiB, at least 64):
        the runtime formats it, and ``SandboxBuilder.mount_volume`` attaches
        it by name."""
        builder = cls(name, quota_bytes=bytes)
        builder._managed = True
        return builder

    # Setting `disk_image` or `fstype` directly counts like calling the method.
    def __setattr__(self, name: str, value: Any) -> None:
        super().__setattr__(f"_{name}" if name in ("disk_image", "fstype") else name, value)

    def with_dir(self, dir: str) -> "VolumeBuilder":
        self.dir = dir
        return self

    def disk_image(self, image: str) -> "VolumeBuilder":
        self._disk_image = image
        return self

    def fstype(self, fstype: str) -> "VolumeBuilder":
        self._fstype = fstype
        return self

    def volume_quota(self, bytes: int) -> "VolumeBuilder":
        self.quota_bytes = bytes
        return self

    def build(self) -> Dict[str, Any]:
        spec: Dict[str, Any] = {"name": self.name}
        for key, value in (
            ("dir", self.dir),
            ("disk_image", self._disk_image),
            ("fstype", self._fstype),
            ("quota_bytes", self.quota_bytes),
        ):
            if value is not None:
                spec[key] = value
        if self._managed:
            spec["managed"] = True
        return spec


class Sandbox:
    """A handle bound to one sandbox."""

    def __init__(self, client: "SandboxClient", name: str) -> None:
        self._client = client
        self._name = name

    @property
    def name(self) -> str:
        return self._name

    # lifecycle ---------------------------------------------------------
    def state(self) -> str:
        return self._client._call({"type": "status", "name": self._name})["state"]

    def info(self) -> Dict[str, Any]:
        return self._client.get(self._name)

    def start(self, env: Optional[Dict[str, str]] = None) -> None:
        """Start the stopped sandbox. The values of its environment are saved
        nowhere: what the helper can't find again is named in the
        ``invalid_state`` error, and has to be given in ``env``."""
        self._start("start", env)

    def _start(self, verb: str, env: Optional[Dict[str, str]]) -> None:
        req: Dict[str, Any] = {"type": verb, "name": self._name}
        if env is not None:
            if not self._client.supports("start_env"):
                raise NanosbError(
                    "unsupported",
                    "this helper would start the sandbox without the environment it is"
                    " given; update the runtime",
                )
            req["env"] = env
        self._client._call(req)

    def stop(self, force: bool = False) -> None:
        self._client._call({"type": "stop", "name": self._name, "force": force})

    def kill(self) -> None:
        self._client._call({"type": "kill", "name": self._name})

    def kill_with(self, signal: int) -> None:
        self._client._call({"type": "kill", "name": self._name, "signal": signal})

    def restart(self, env: Optional[Dict[str, str]] = None) -> None:
        """Restart the sandbox; ``env`` as for :meth:`start`, of a stopped one."""
        self._start("restart", env)

    def wait(self, timeout=None):
        """Block until the sandbox reaches a terminal state."""
        req = {"type": "wait", "name": self._name}
        if timeout is not None:
            if isinstance(timeout, datetime.timedelta):
                timeout_secs = timeout.total_seconds()
            else:
                timeout_secs = float(timeout)
            req["timeout_secs"] = int(timeout_secs)
        resp = self._client._call(req)
        return (resp["exit_code"], resp["exited_at_ms"], resp["state"])

    def remove(self, force: bool = False) -> None:
        self._client._call({"type": "remove", "name": self._name, "force": force})

    def pause(self) -> None:
        self._client._call({"type": "pause", "name": self._name})

    def resume(self) -> None:
        self._client._call({"type": "resume", "name": self._name})

    def touch(self) -> None:
        self._client._call({"type": "touch", "name": self._name})

    def drain(self) -> None:
        self._client._call({"type": "drain", "name": self._name})

    def modify(self, spec: Dict[str, Any]) -> None:
        self._client._call({"type": "modify", "name": self._name, "spec": spec})

    def wait_until_stopped(self, timeout_secs: float = 30.0) -> str:
        _, _, state = self.wait(timeout_secs)
        return state

    # execution ---------------------------------------------------------
    def exec(self, command: str, args: Optional[List[str]] = None) -> Dict[str, Any]:
        return self.exec_with({"command": command, "args": args or []})

    def exec_with(self, request: Dict[str, Any]) -> Dict[str, Any]:
        req = dict(request)
        req["type"] = "exec"
        req["name"] = self._name
        req.setdefault("args", [])
        return self._client._call(req)

    def shell(self, script: str) -> Dict[str, Any]:
        return self._client._call({"type": "shell", "name": self._name, "script": script})

    def exec_stream(self, request: Dict[str, Any], on_event: Callable[[Dict[str, Any]], None]) -> int:
        req = dict(request)
        req["type"] = "exec_stream"
        req["name"] = self._name
        req.setdefault("args", [])
        code = -1
        with _Conn(self._client._socket) as conn:
            conn.send(req)
            ack = conn.recv()
            if ack.get("type") == "error":
                raise NanosbError(ack.get("code", "internal"), ack.get("message", ""))
            while True:
                resp = conn.next_frame()
                if resp.get("type") != "guest":
                    continue
                event = resp.get("event")
                if event == "exit":
                    code = resp.get("code", -1)
                    on_event(resp)
                    break
                if event == "error":
                    on_event(resp)
                    raise NanosbError("internal", resp.get("message", ""))
                on_event(resp)
        return code

    def shell_stream(self, script: str, on_event: Callable[[Dict[str, Any]], None]) -> int:
        return self.exec_stream({"command": script, "shell": True}, on_event)

    def attach(self, on_event: Callable[[Dict[str, Any]], None]) -> None:
        with _Conn(self._client._socket) as conn:
            conn.send({"type": "attach", "name": self._name})
            ack = conn.recv()
            if ack.get("type") == "error":
                raise NanosbError(ack.get("code", "internal"), ack.get("message", ""))
            while True:
                resp = conn.next_frame()
                if resp.get("type") != "guest":
                    continue
                on_event(resp)
                if resp.get("event") in ("exit", "error"):
                    break

    def attach_session(self) -> "AttachSession":
        conn = _Conn(self._client._socket)
        conn.send({"type": "attach", "name": self._name})
        ack = conn.recv()
        if ack.get("type") == "error":
            conn.close()
            raise NanosbError(ack.get("code", "internal"), ack.get("message", ""))
        return AttachSession(conn)

    # observability -----------------------------------------------------
    def metrics(self) -> Dict[str, Any]:
        return self._client._call({"type": "metrics", "name": self._name})

    def metrics_stream(
        self, interval_ms: Optional[int], on_event: Callable[[Dict[str, Any]], None]
    ) -> None:
        req: Dict[str, Any] = {"type": "metrics_stream", "name": self._name}
        if interval_ms is not None:
            req["interval_ms"] = interval_ms
        with _Conn(self._client._socket) as conn:
            conn.send(req)
            ack = conn.recv()
            if ack.get("type") == "error":
                raise NanosbError(ack.get("code", "internal"), ack.get("message", ""))
            while True:
                resp = conn.next_frame()
                if resp.get("type") != "event":
                    continue
                if resp.get("event") == "done":
                    break
                if resp.get("event") == "metrics":
                    on_event(resp)

    def logs(self, tail: Optional[int] = None) -> List[Dict[str, Any]]:
        req: Dict[str, Any] = {"type": "logs", "name": self._name, "follow": False}
        if tail is not None:
            req["tail"] = tail
        return self._client._call(req)["lines"]

    def logs_with(
        self,
        tail: Optional[int] = None,
        cursor: Optional[int] = None,
        source: Optional[str] = None,
    ) -> List[Dict[str, Any]]:
        req: Dict[str, Any] = {"type": "logs", "name": self._name, "follow": False}
        if tail is not None:
            req["tail"] = tail
        if cursor is not None:
            req["cursor"] = cursor
        if source is not None:
            req["source"] = source
        return self._client._call(req)["lines"]

    def logs_follow(self, on_line: Callable[[Dict[str, Any]], None], tail: Optional[int] = None) -> None:
        req: Dict[str, Any] = {"type": "logs", "name": self._name, "follow": True}
        if tail is not None:
            req["tail"] = tail
        with _Conn(self._client._socket) as conn:
            conn.send(req)
            ack = conn.recv()
            if ack.get("type") == "error":
                raise NanosbError(ack.get("code", "internal"), ack.get("message", ""))
            while True:
                resp = conn.next_frame()
                if resp.get("type") != "event":
                    continue
                if resp.get("event") == "done":
                    break
                if resp.get("event") == "log":
                    on_line(resp)

    def logs_follow_with(
        self,
        on_line: Callable[[Dict[str, Any]], None],
        tail: Optional[int] = None,
        cursor: Optional[int] = None,
        source: Optional[str] = None,
    ) -> None:
        req: Dict[str, Any] = {"type": "logs", "name": self._name, "follow": True}
        if tail is not None:
            req["tail"] = tail
        if cursor is not None:
            req["cursor"] = cursor
        if source is not None:
            req["source"] = source
        with _Conn(self._client._socket) as conn:
            conn.send(req)
            ack = conn.recv()
            if ack.get("type") == "error":
                raise NanosbError(ack.get("code", "internal"), ack.get("message", ""))
            while True:
                resp = conn.next_frame()
                if resp.get("type") != "event":
                    continue
                if resp.get("event") == "done":
                    break
                if resp.get("event") == "log":
                    on_line(resp)

    # filesystem --------------------------------------------------------
    def fs_read(self, path: str, offset: Optional[int] = None, length: Optional[int] = None) -> bytes:
        req: Dict[str, Any] = {"type": "fs_read", "name": self._name, "path": path}
        if offset is not None:
            req["offset"] = offset
        if length is not None:
            req["length"] = length
        return _unb64(self._client._call(req)["data_base64"])

    def fs_read_range(self, path: str, offset: int, length: int) -> bytes:
        return _unb64(
            self._client._call(
                {"type": "fs_read", "name": self._name, "path": path, "offset": offset, "length": length}
            )["data_base64"]
        )

    def fs_read_stream(
        self, path: str, chunk_size: int, on_chunk: Callable[[bytes], None]
    ) -> None:
        chunk_size = max(chunk_size, 1)
        offset = 0
        while True:
            chunk = self.fs_read_range(path, offset, chunk_size)
            if not chunk:
                break
            on_chunk(chunk)
            if len(chunk) < chunk_size:
                break
            offset += len(chunk)

    def fs_write_stream(self, path: str, data: bytes, chunk_size: int) -> None:
        with _Conn(self._client._socket) as conn:
            conn.send({"type": "fs_write_stream", "name": self._name, "path": path})
            ack = conn.recv()
            if ack.get("type") == "error":
                raise NanosbError(ack.get("code", "internal"), ack.get("message", ""))
            chunk_size = max(chunk_size, 1)
            chunks = [data[i : i + chunk_size] for i in range(0, len(data), chunk_size)]
            if not chunks:
                chunks = [b""]
            for i, chunk in enumerate(chunks):
                conn.call(
                    {"type": "fs_data", "data_base64": _b64(chunk), "eof": i == len(chunks) - 1}
                )

    def fs_read_to_string(self, path: str) -> str:
        return self._client._call(
            {"type": "fs_read_to_string", "name": self._name, "path": path}
        )["content"]

    def fs_write(self, path: str, data: bytes, append: bool = False) -> None:
        self._client._call(
            {
                "type": "fs_write",
                "name": self._name,
                "path": path,
                "data_base64": _b64(data),
                "append": append,
            }
        )

    def fs_list(self, path: str) -> List[Dict[str, Any]]:
        return self._client._call({"type": "fs_list", "name": self._name, "path": path})["entries"]

    def fs_stat(self, path: str) -> Dict[str, Any]:
        return self._client._call({"type": "fs_stat", "name": self._name, "path": path})

    def fs_exists(self, path: str) -> bool:
        return self._client._call({"type": "fs_exists", "name": self._name, "path": path})["exists"]

    def fs_mkdir(self, path: str, recursive: bool = False) -> None:
        self._client._call(
            {"type": "fs_mkdir", "name": self._name, "path": path, "recursive": recursive}
        )

    def fs_remove(self, path: str) -> None:
        self._client._call({"type": "fs_remove", "name": self._name, "path": path})

    def fs_remove_dir(self, path: str, recursive: bool = False) -> None:
        self._client._call(
            {"type": "fs_remove_dir", "name": self._name, "path": path, "recursive": recursive}
        )

    def fs_copy(self, src: str, dst: str) -> None:
        self._client._call({"type": "fs_copy", "name": self._name, "from": src, "to": dst})

    def fs_rename(self, src: str, dst: str) -> None:
        self._client._call({"type": "fs_rename", "name": self._name, "from": src, "to": dst})

    def fs_copy_from_host(self, host_path: str, guest_path: str) -> None:
        self._client._call(
            {"type": "fs_copy_from_host", "name": self._name, "host_path": host_path, "guest_path": guest_path}
        )

    def fs_copy_to_host(self, guest_path: str, host_path: str) -> None:
        self._client._call(
            {"type": "fs_copy_to_host", "name": self._name, "host_path": host_path, "guest_path": guest_path}
        )

    # storage / secrets / snapshots ------------------------------------
    def volume_create(self, name: str, dir: Optional[str] = None) -> Dict[str, Any]:
        return self._client._call(
            {"type": "volume_create", "name": self._name, "volume": {"name": name, "dir": dir}}
        )

    def volume_list(self) -> List[Dict[str, Any]]:
        return self._client._call({"type": "volume_list", "name": self._name})["volumes"]

    def volume_get(self, volume: str) -> Dict[str, Any]:
        return self._client._call({"type": "volume_get", "name": self._name, "volume": volume})

    def volume_remove(self, volume: str) -> None:
        self._client._call({"type": "volume_remove", "name": self._name, "volume": volume})

    def volume_fs(self, name: str) -> str:
        info = self.volume_get(name)
        if info.get("dir"):
            return info["dir"]
        home = os.environ.get("NANOSB_HOME") or os.path.join(
            os.path.expanduser("~"), ".nanosandbox"
        )
        return os.path.join(home, "volumes", name)

    def mount_add(self, mount: Dict[str, Any]) -> None:
        self._client._call({"type": "mount_add", "name": self._name, "mount": mount})

    def secret_set(self, key: str, value: str) -> None:
        self._client._call({"type": "secret_set", "name": self._name, "key": key, "value": value})

    def secret_list(self) -> List[Dict[str, Any]]:
        return self._client._call({"type": "secret_list", "name": self._name})["secrets"]

    def secret_remove(self, key: str) -> None:
        self._client._call({"type": "secret_remove", "name": self._name, "key": key})

    def snapshot_create(self, dest: Optional[str] = None) -> Dict[str, Any]:
        return self._client._call(
            {"type": "snapshot_create", "name": self._name, "dest": dest, "include_memory": False}
        )

    def snapshot_restore(self, snapshot: str, name: str) -> None:
        self._client._call({"type": "snapshot_restore", "snapshot": snapshot, "name": name})

    def snapshot_fork(self, snapshot: str, name: str) -> None:
        self._client._call({"type": "snapshot_fork", "snapshot": snapshot, "name": name})

    def snapshot_remove(self, snapshot: str) -> None:
        self._client._call({"type": "snapshot_remove", "snapshot": snapshot})


# The most characters of one ``attach_input`` frame, 64 KiB at most: the helper
# refuses a frame that is too long.
_INPUT_CHUNK = 16 * 1024

# How long what the helper said before it hung up is waited for: it is there
# already, or never comes.
_HANG_UP_WAIT = 1.0


class AttachSession:
    """A live attach session: drive console input/resize and read guest events
    on the same connection. `read_events` returns `None` once the stream ends.

    One thread can read while another writes. Whoever waits reads the
    connection, one at a time, and hands each frame to where it belongs."""

    def __init__(self, conn: _Conn) -> None:
        self._conn = conn
        # Held for a whole input: no other comes between its frames.
        self._typing = threading.Lock()
        # Requests go out in the order they are counted.
        self._sending = threading.Lock()
        # Guards everything below; notified when a frame has come or the
        # connection can be read.
        self._changed = threading.Condition()
        self._reading = False
        # Guest events not yet given out by read_events.
        self._pending: Deque[Dict[str, Any]] = deque()
        self._ended = False
        self._sent = 0
        self._acked = 0  # acks come in request order
        # The ``error`` frame that ended the stream, until it is raised: by the
        # request that waited for its ack, else by read_events.
        self._failure: Optional[NanosbError] = None
        self._answers_request = False

    def send_input(self, data: bytes) -> None:
        text = data.decode("utf-8", errors="replace")
        with self._typing:
            # An empty input is a frame, too.
            for at in range(0, max(len(text), 1), _INPUT_CHUNK):
                self._control({"type": "attach_input", "data": text[at : at + _INPUT_CHUNK]})

    def resize(self, cols: int, rows: int) -> None:
        self._control({"type": "attach_resize", "cols": cols, "rows": rows})

    def _control(self, message: Dict[str, Any]) -> None:
        """Send ``message`` and wait for its ack. The helper sends console
        output whenever there is some, so also before the ack: it is kept for
        ``read_events``."""
        request = self._send_request(message)
        with self._changed:
            self._await(lambda: self._acked >= request)
            if self._acked >= request:
                return
            if self._failure is not None and self._answers_request:
                self._raise_failure()
            raise self._ended_error()

    def _send_request(self, message: Dict[str, Any]) -> int:
        """Send ``message`` and return its number."""
        with self._sending:
            with self._changed:
                if self._ended:
                    raise self._ended_error()
                self._sent += 1
                request = self._sent
            try:
                self._conn.send(message)
            except BaseException as err:
                with self._changed:
                    if isinstance(err, ConnectionError) or getattr(err, "errno", None) == errno.ENOTCONN:
                        # The helper hung up. It may have said why: that is read
                        # first, by whoever reads.
                        with contextlib.suppress(OSError, NanosbError, ValueError):
                            self._await(lambda: False, _HANG_UP_WAIT)
                    self._sent -= 1
                    if self._failure is not None and self._answers_request:
                        self._raise_failure()
                raise
            return request

    def _await(self, done: Callable[[], bool], limit: Optional[float] = None) -> None:
        """Wait until ``done`` or the end of the stream, reading the connection
        while nobody else does; ``limit`` seconds at most (``OSError``). Called with
        ``_changed`` held."""
        until = None if limit is None else time.monotonic() + limit
        while not done() and not self._ended:
            left = None if until is None else until - time.monotonic()
            if left is not None and left <= 0:
                raise socket.timeout("timed out")
            if self._reading:
                self._changed.wait(left)
                continue
            self._reading = True
            self._changed.release()
            try:
                frame = self._conn.recv() if left is None else self._conn.recv_within(left)
            finally:
                self._changed.acquire()
                self._reading = False
                self._changed.notify_all()
            self._take(frame)

    def _take(self, frame: Dict[str, Any]) -> None:
        """Keep one frame. Called with ``_changed`` held."""
        kind = frame.get("type")
        if kind == "ok":
            self._acked += 1
        elif kind == "error":
            self._ended = True
            self._failure = NanosbError(frame.get("code", "internal"), frame.get("message", ""))
            self._answers_request = self._sent > self._acked
        elif kind == "guest":
            if frame.get("event") in ("exit", "error"):
                self._ended = True
            else:
                self._pending.append(frame)

    def _raise_failure(self) -> None:
        failure, self._failure = self._failure, None
        raise failure

    @staticmethod
    def _ended_error() -> NanosbError:
        return NanosbError("transport", "attach stream ended before the ack")

    def read_events(self) -> Optional[Dict[str, Any]]:
        with self._changed:
            self._await(lambda: bool(self._pending))
            if self._pending:
                return self._pending.popleft()
            if self._failure is not None and not self._answers_request:
                self._raise_failure()
            return None

    def close(self) -> None:
        self._conn.close()


class SandboxClient:
    """A protocol client. Each call dials and re-negotiates (stateless)."""

    def __init__(self, socket_path: str) -> None:
        self._socket = socket_path
        with _Conn(socket_path) as conn:
            self._caps: List[str] = conn.hello.get("capabilities", [])
            self._protocol: str = conn.protocol
            self._helper_version: Optional[str] = conn.hello.get("helper_version")

    @classmethod
    def connect(cls, socket_path: str) -> "SandboxClient":
        return cls(socket_path)

    def capabilities(self) -> List[str]:
        return list(self._caps)

    def protocol_version(self) -> str:
        """The protocol version negotiated in ``hello`` (``"1.0.0"`` or
        ``"1.1.0"``; ``docker``/``docker_bridge`` need ``"1.1.0"``)."""
        return self._protocol

    def helper_version(self) -> Optional[str]:
        """The helper's version from ``hello_ok`` (informational)."""
        return self._helper_version

    def supports(self, capability: str) -> bool:
        return capability in self._caps

    def _call(self, message: Dict[str, Any]) -> Dict[str, Any]:
        with _Conn(self._socket) as conn:
            return conn.call(message)

    def ping(self) -> str:
        return self._call({"type": "ping"})["version"]

    def list(self, all: bool = False, label: Optional[str] = None) -> List[Dict[str, Any]]:
        req: Dict[str, Any] = {"type": "list", "all": all}
        if label is not None:
            req["label"] = label
        return self._call(req)["sandboxes"]

    def list_with_label(self, label: str, all: bool = False) -> List[Dict[str, Any]]:
        return self._call({"type": "list", "all": all, "label": label})["sandboxes"]

    def list_page(
        self,
        limit: Optional[int] = None,
        cursor: Optional[str] = None,
        label: Optional[str] = None,
    ) -> Dict[str, Any]:
        req: Dict[str, Any] = {"type": "list", "all": True}
        if limit is not None:
            req["limit"] = limit
        if cursor is not None:
            req["cursor"] = cursor
        if label is not None:
            req["label"] = label
        return self._call(req)

    def snapshots(self) -> List[Dict[str, Any]]:
        return self._call({"type": "snapshot_list"})["snapshots"]

    # volumes of the host: no sandbox is needed ------------------------
    def volume_create(self, spec: Dict[str, Any]) -> Dict[str, Any]:
        """Create a volume from a ``VolumeBuilder`` spec."""
        return self._call({"type": "volume_create", "volume": spec})

    def volume_list(self) -> List[Dict[str, Any]]:
        return self._call({"type": "volume_list"})["volumes"]

    def volume_get(self, volume: str) -> Dict[str, Any]:
        return self._call({"type": "volume_get", "volume": volume})

    def volume_remove(self, volume: str) -> None:
        self._call({"type": "volume_remove", "volume": volume})

    def volume_checkpoint(self, volume: str) -> Dict[str, Any]:
        """Save the present content of a shared volume as a version. A sandbox
        that uses the volume keeps running."""
        return self._call({"type": "volume_checkpoint", "volume": volume})

    def volume_checkpoints(self, volume: str) -> List[Dict[str, Any]]:
        """The saved versions of a shared volume, newest first."""
        return self._call({"type": "volume_checkpoints", "volume": volume})["checkpoints"]

    def volume_restore(self, volume: str, checkpoint: str) -> Dict[str, Any]:
        """Make a saved version the content of a shared volume that no sandbox
        uses. The present content is saved first."""
        return self._call({"type": "volume_restore", "volume": volume, "checkpoint": checkpoint})

    def volume_copy(self, volume: str, new_name: str) -> Dict[str, Any]:
        """Make the shared volume ``new_name`` with the present content of
        ``volume``. Later changes to one do not reach the other."""
        return self._call({"type": "volume_copy", "volume": volume, "new_name": new_name})

    def get(self, name: str) -> Dict[str, Any]:
        return self._call({"type": "get", "name": name})

    def create(self, spec: Dict[str, Any]) -> Sandbox:
        self._call({"type": "create", "spec": spec})
        return Sandbox(self, spec["name"])

    def create_with(self, builder: SandboxBuilder) -> Sandbox:
        spec = builder.build()
        if "name" not in spec:
            raise ValueError("spec.name is required to create")
        return self.create(spec)

    def sandbox(self, name: str) -> Sandbox:
        return Sandbox(self, name)
