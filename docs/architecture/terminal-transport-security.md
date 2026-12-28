# Terminal transport security (threat model)

Scope: every channel the TUI, the CLI and the cloud front doors use to reach a
sandbox's terminal, exec and control surfaces. Epic #288, TTY-9 #297.

## Assets and trust boundaries

- **Host user.** Owns `~/.nanosandbox` (or `$NANOSB_HOME`) and runs `nanosb`.
  Fully trusted.
- **Other host users.** Untrusted. They must not reach any sandbox socket.
- **Code inside the guest.** Untrusted: it is the agent's workload. It may run
  anything as the guest user. It must not gain more than the exec request
  granted, and it must not reach the exec agent's control surface on its own.

## Sockets

| Socket / listener | Who can connect | What it grants | Controls |
|---|---|---|---|
| `<sandbox_dir>/control.sock` (supervisor, NDJSON) | host processes that can open the path | full sandbox control: exec, attach, stop, restart, secrets, fs | mode `0600`; **peer uid check on every platform** (`SO_PEERCRED` on Linux, `getpeereid` on macOS; previously Linux only); request lines capped at 1 MiB (`read_line_bounded`), so a client cannot grow supervisor memory without bound |
| `<sandbox_dir>/exec.sock` (libkrun vsock bridge) | host processes that can open the path | run any command in the guest as the exec agent's user; guest fs | the sandbox directory is `0700` before anything is in it (`create_private_dir`), and libkrun makes the socket there; **chmod `0600` by the supervisor** as soon as the socket appears (`secure_exec_socket`, verified after the chmod). The start fails when either mode cannot be set. No peer uid check: libkrun accepts the connections itself; frames capped at 64 MiB (v1) / 4 MiB data, 64 KiB control (v2), checked from the header before any allocation, on both sides |
| guest vsock port 1024 (exec agent) | the host bridge **and**, because the pinned libkrunfw enables `CONFIG_VSOCKETS_LOOPBACK`, any process inside the guest via CID 1 | same as above, from inside the guest | **peer CID check**: only CID 2 (host) is served (`peer::is_host_peer`); other peers are closed and logged |
| gvproxy SSH forward (host `127.0.0.1:<port>` → guest `:22`) | any local process | an SSH login if the guest runs sshd | **disabled** (`-ssh-port -1`); nothing used it, since terminals run over the exec channel |
| gvproxy control socket (`-listen unix://…`) | host processes that can open the path | port-forward management | in a folder of its own, `/tmp/nanosb-<id>` with mode `0700` (`SocketDir`) |

## Threats and mitigations

1. **Guest workload escalates through the exec agent.** Before this change,
   `connect(AF_VSOCK, CID 1, 1024)` from inside the guest reached the agent and
   could spawn processes with the agent's privileges, outside any exec-request
   limits. The agent now rejects every peer whose CID is not 2. Test:
   `peer::tests::local_and_guest_cids_are_rejected`. VM check: connecting to
   `(1, 1024)` from inside the guest gets the connection closed.
2. **Another host user drives a sandbox.** The control socket was protected by
   mode bits only on macOS. Now a uid check also runs on macOS. `exec.sock` is
   made in a directory that only the owner can enter, and is tightened to `0600`
   explicitly instead of depending on the umask.
3. **Memory exhaustion via oversized frames or lines.** Every length is checked
   against a cap before allocating, on the host (`exec_frame.rs`, v2
   `Decoder`) and in the guest (`wire::read_v1`, `wire::read_v2`). Control
   lines are bounded.
4. **Exec agent starvation.** The agent used to serve one connection at a time,
   so a long interactive session blocked uploads and fs calls. Connections now
   run concurrently, capped at 64. Host fs calls can set a timeout, and
   uploads use 60 s, so a wedged guest cannot hang the TUI.
5. **Session hijack.** Persistent session ids (`s<n>`) are not secrets.
   Attaching needs an admitted connection, meaning host CID plus a `0600`
   socket, so anyone who can attach could also have run a new command.

## Residual risks

- Code running as the **same host user** can drive any sandbox (by design).
- `CONFIG_VSOCKETS_LOOPBACK` stays enabled in libkrunfw. A future in-guest
  vsock listener must apply the same CID check.
- The TSI network fallback (used when gvproxy is missing, and only with
  [`network.scope`](../network-scope.md) `any`) shares the host network namespace
  (`runtime/crates/runtime/src/runtime/libkrun.rs`). See
  [`../reports/2026-12-guest-egress-benchmark.md`](../reports/2026-12-guest-egress-benchmark.md).

Related: [`../protocol/exec-channel.md`](../protocol/exec-channel.md),
[`../../runtime/docs/zero-image-customization-security.md`](../../runtime/docs/zero-image-customization-security.md).
