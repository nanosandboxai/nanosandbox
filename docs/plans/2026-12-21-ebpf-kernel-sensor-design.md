# eBPF kernel sensor and per-layer monitoring settings — design

Status: **decisions recorded, awaiting final approval** (2026-12-21). Supersedes the Linux-audit
kernel sensor of the activity-monitoring design
([2026-12-13-microvm-activity-monitoring-design.md](2026-12-13-microvm-activity-monitoring-design.md),
§6 "guest kernel sensor") once implemented. Epic #371.

## 1. Why

The guest kernel sensor records what agents do inside the microVM: exec with
argv, outbound connections, privilege changes, tamper attempts, and file
changes in sensitive guest-local directories. Today it is built on Linux audit.
Measured cost (2026-12, aarch64 + Linux/KVM CI):

| Configuration | Realistic workload | Exec storm |
|---|---|---|
| Kernel sensor off | +1.1 % | +6.8 % |
| Audit, full rules | +16.1 % | +21 % |
| Audit, no rules at all | +14.5 % | +32 % |

Linux exec throughput drops 13 %. The budgets are 5 % (overhead) and 3 %
(throughput). The cost comes from enabling audit itself, not from the rules,
so audit cannot meet them.

The user decided:

1. **The kernel layer moves to eBPF, using kernel security (LSM) hooks plus
   scheduler tracepoints.** Audit is removed. There is no fallback: eBPF is
   the only collector for this layer.
2. **Every monitoring layer is configurable.** The person who launches the
   sandbox decides which layers run, in the sandbox's own settings
   (`sandbox.yml` locally, the `SandboxSpec` in the cloud). The host policy
   file can no longer force layers on; it only supplies defaults.

## 2. Goals, non-goals, anti-goals

Goals
- **Full parity with the audit sensor** (user decision 2026-12-21): every
  syscall the audit rule set v1 covers (`audit_rules.rs`) is still recorded,
  failed attempts included, each with its result (`success`, `exit`). Where
  a hook runs before the action, an `fexit` program (or the matching
  `sched`/`sys_exit` point) supplies the result. If one hook alone breaks the
  overhead budget, the user is asked; it is never dropped silently.
- Same events as today (`proc.exec`, `proc.exit`, `proc.connect`,
  `proc.priv`, `proc.tamper`, `fs.local.*`, `sensor.*`), same fields, same
  log, so detection rules, export (OCSF, Prometheus, cloud archive) and the ML
  data do not change.
- Overhead gate ≤ 5 % on the realistic workload and exec-throughput loss
  ≤ 3 %, measured by `sensor-overhead.sh` (formerly `audit-overhead.sh`)
  and `exec-throughput.sh` against a sandbox with the proc layer off, on
  Linux/KVM x86_64, aarch64 and Windows.
- **Platforms** (user decision 2026-12-21): Linux/KVM x86_64, macOS aarch64
  and Windows (WHP, Linux 7.3 kernel built in `nanosanbox-win`) must PASS on
  real runs. The SEV, TDX and riscv64 firmware variants must build with the
  overlay and pass the `--built` config check (no hardware to run them).
  Because two kernel versions are in scope (6.12 and 7.3), the programs use
  CO-RE relocations against the kernel's own BTF rather than one fixed
  kernel's layouts.
- Guest root (Docker mode) cannot detach, blind or kill the sensor; every
  attempt is denied and recorded.
- Each layer can be turned on or off per sandbox, identically through all
  three front doors (local CLI, node agent, containerd shim).

Non-goals
- Per-event-kind switches inside a layer (for example "proc but not
  connect"). Layers are the unit. (Can be added later as an additive field.)
- Monitoring host processes. Only the guest.
- Supporting firmware without the eBPF overlay for the kernel layer.

Anti-goals (a failure even if it works)
- A sandbox silently getting less monitoring than its settings ask for.
- Reading syscall arguments from process memory where the process could
  change them after the read (time-of-check/time-of-use swap).
- Breaking Docker inside the guest (runc uses cgroup-device BPF programs).
- Any change to the log format or the event schema that breaks existing
  consumers.

## 3. Approaches considered

| | Approach | Trade-off | Decision |
|---|---|---|---|
| 1 | **LSM hooks + scheduler tracepoints** | Only the recorded actions pay; arguments are the kernel's own copies; the same hooks give tamper protection. Needs `CONFIG_BPF_LSM` and BTF in the firmware (adds `pahole` to the build). | **Chosen** |
| 2 | One raw tracepoint on every syscall | No BTF; but every syscall runs the program (cost close to audit) and tamper protection needs another mechanism. | Rejected |
| 3 | Per-syscall tracepoints | Cheaper than 2, no BTF; but arguments read from user memory (swap race) and no tamper protection. | Rejected |

Also rejected earlier: keeping audit (cannot meet the budget), a built-in
kernel module (kernel patch carry), seccomp user-notify (argument race),
proc connector (loses data).

## 4. Design: the eBPF sensor

### 4.1 Where it runs

Unchanged process model: libkrun init starts `exec-agent monitor <port>
<ctl-fd>` as root (the `KRUN_MONITOR` hook, fork commit `45d236e3`) before
the workload. The relay now loads and attaches the eBPF programs instead of
configuring audit, then writes the ready byte. Init starts the workload only
after that, so nothing the workload does is unrecorded.

**Which binary.** The relay is the guest agent from its read-only share
`agent-bin` (`/.nanosb-bin/exec-agent`; disk mode: the boot agent). With
the `proc` layer on, the supervisor stages that share for every front door,
also where no exec channel was asked for (`nanosb run` without `--exec`,
`nanosb apply`), and a directory-root VM whose resident exec agent is not
configured (no exec channel, or the agent as PID 1) runs the relay from it.
The runtime refuses to boot a monitored VM with no agent to run the relay
from: before this (fixed 2026-12-23), such a directory-root workload ran
without the relay and the run was failed only at its end.

**Pinned init.** What follows is the fork init from branch
`feat/init-wait-relay` (commits `2570970f`, `00aebabc`, `bc8ecd2e`,
`de44cc45`, `dbc99606`, `38ee9840`, `ac1c9923`; user decision D4,
2026-12-22), fast-forwarded into `nanosandbox` and pinned as `ac1c9923`
on 2026-12-23. The earlier pin (`318bec16`) waited 10 s for the ready byte
and started the workload anyway.
`KRUN_MONITOR` set means the `proc` layer is on; the env contract is
unchanged:

- `<ctl-fd>` is the relay's end of a unix socket pair. Init waits at most
  **30 s** for the ready byte (the host's own deadline). If the relay exits
  first or the byte does not come, init starts neither the exec agent nor
  the workload and stops the VM (was: a warning after 10 s, then the
  workload ran unmonitored until the host's deadline). Init checks the
  relay once more just before it forks the workload.
- While the VM runs, the relay's end stops the VM at once: PID 1 polls the
  control socket and a signalfd for SIGCHLD, kills every process and powers
  off (was: the workload ran on until the host's 6 s heartbeat check). A
  dying relay is unreapable for seconds: each of its ~120 eBPF link
  detaches waits for an RCU grace period. An exiting task closes its fds in
  ascending order and releases the files last-closed first, so the relay
  moves the control socket to its highest fd before anything else: its end
  reaches init first on every death, an uncatchable SIGKILL included
  (`cgroup.kill`, the OOM killer; test hook `vanish`). The relay also shuts
  the socket down itself on every exit path it can catch (`end_ctl`:
  `main`, a panic hook, handlers for every signal whose default action ends
  the process, the test hooks). Measured (aarch64, hooks `exit` and
  `vanish`, from the relay's end to the VM process's end): well under 1 s.
  This rests on kernel behaviour, not an ABI (`close_files` walks upwards,
  `task_work_run` runs newest first: checked in the 6.12 and 7.3 sources);
  the host's 6 s heartbeat gap is the backstop.
- A relay that stalls without dying (frozen, starved of CPU, stuck): the
  relay ticks init (`T`) every 100 ms from a thread of its own at
  `SCHED_FIFO` priority 1, so that normal-priority load inside the guest
  does not delay it. The thread becomes realtime during the relay's start,
  before the ready byte, and a refusal fails the start (Error frame
  `sensor start: tick thread: SCHED_FIFO refused …`, no ready byte, no
  workload): init's bound is sized for a realtime tick, and with a
  normal-priority one a busy guest could make init stop a healthy sandbox.
  Init then enables the controllers the runtime lists in
  `KRUN_MONITOR_CGROUPS` for the root's children: `cpuset` and `pids`
  for a sandbox without the Docker daemon, every controller (the
  variable unset, also what an older runtime sends) for one with it.
  `cpu` comes on only when listed or with the variable unset, i.e. in
  Docker mode, and then init refuses the start (122) when the kernel
  refuses it (Docker's `--cpus` and the relay's `cpu.weight` hold need
  it). User decision 2026-12-24, verbatim: **"cpu only with Docker"**:
  "the guest init turns on the cgroup `cpu` controller only when
  `KRUN_MONITOR_CGROUPS` lists it, which in practice means Docker-mode
  sandboxes. Outside Docker the relay loses its cpu.weight protection,
  and its SCHED_FIFO tick thread stays." The cause: on x86_64 the `cpu`
  controller alone cost 7 % (disk root) to 17 % (directory root) of exec
  output throughput (the sensor itself nothing on that path; §7), above
  the 3 % gate. User-visible: outside Docker mode, cgroups the workload
  creates (its own dockerd included) cannot limit CPU (`docker run
  --cpus`); Docker mode keeps every controller (fork branch
  `feat/init-cpu-docker-only`, `runtime/scripts/patches/README.md`). The reason is cost:
  out of the root cgroup, an enabled controller accounts for every
  process whether anything uses it, and `memory` and `io` together cost
  about one point of run time on a disk (ext4) root (with them the
  sensor measured +4.0 to +5.6 % on aarch64, at the 5 % gate of §7).
  `cpuset` and `pids` cost nothing measurable (`cpu` does on x86_64:
  above). This is decided
  behaviour (user decision 2026-12-23: `memory` and `io` only in Docker
  mode), and it is user-visible: in a monitored sandbox without Docker
  mode, cgroups the workload creates itself cannot limit memory or I/O.
  A container runtime started by hand there (a `dockerd`, podman,
  nerdctl, containerd) runs and `--cpus` works, but `--memory` and I/O
  limits fail; k3s, kind and a kubelet do not start, because they need
  the `memory` controller. Such workloads use Docker mode, which has
  every controller, or turn the `proc` layer off. Limits a cloud Pod
  sets apply to the VM on the host and are not affected. A listed controller
  that cannot be enabled is named on the guest console and the workload
  runs without it. Both need a guest kernel without `RT_GROUP_SCHED`
  (§4.5): with it, a realtime task outside the root cgroup makes `+cpu`
  fail (EINVAL), and a task in a cpu cgroup cannot become realtime (EPERM).
  Because the relay switches before the ready byte and init enables `cpu`
  after it, such a kernel refuses every monitored start the same way
  instead of losing one of the two by a race. Verified on aarch64 (test
  hooks `nofifo` and `nocpu`); the x86_64 guest kernel, where upstream has
  `RT_GROUP_SCHED=y`, is rerun on Linux/KVM (`host-load-e2e`,
  `toolchains-e2e`). While
  the workload runs, init stops the VM (122) after 25 checks at least
  100 ms apart without any byte, about 2.5 s: room for a host that
  deschedules one vCPU (checked with every host core busy), well inside the
  host's 6 s heartbeat gap. Checks, not elapsed time, are counted, so a
  paused and resumed VM is not taken for a stall. Only the relay holds the
  other end of the socket (init is protected, below).
- Routes guest root has to kill, freeze or starve the relay without a
  signal it sends (`lsm/task_kill` sees only those): writes to the relay's
  `/proc/<pid>/oom_score_adj` are refused (as every write under
  `/proc/<relay>/`). The relay moves itself into its own cgroup,
  `/sys/fs/cgroup/nanosb-relay`, before its ready byte: entrypoints that
  empty the root cgroup (`docker:dind`, kind, k3s) leave it alone. The
  cgroup v2 control files `cgroup.kill`, `cgroup.freeze`, `cpu.max`,
  `cpu.max.burst`, `cpu.weight`, `cpu.weight.nice`, `cpu.idle`,
  `cpu.uclamp.max`, `cpuset.cpus`, `cpuset.cpus.partition`, `cpuset.mems`,
  `memory.max`, `memory.high`, `memory.oom.group`, `pids.max` and `io.max`
  of any cgroup that holds the relay or init, and any cgroup v1
  `freezer.state`, are refused at open (`lsm/file_open`). They are not
  checked again at every write (amendment of §4.4, user decision
  2026-12-23: "Check at open only"): the set of cgroups that hold the
  relay or init is fixed, because their moves are refused (below), so an
  fd opened before a move attempt gains nothing; `relay-cgroup-e2e`
  (`move`) writes through such fds after the refused moves and checks that
  only the empty cgroups froze. The write-time hook (`lsm/file_permission`)
  ran at every read and write of every file and cost 173 ns per call on
  x86_64. Moves of init or the relay are refused: init puts the workload
  (and so everything Docker and runc create) under
  `/sys/fs/cgroup/nanosb-workload`, in a cgroup namespace rooted there with
  its own cgroup2 view at `/sys/fs/cgroup` (its processes in `/init`, so
  the namespace root stays empty and Docker enables controllers there);
  init stays in the root cgroup and the relay in `/nanosb-relay`; and
  `lsm/inode_permission` refuses `MAY_WRITE` on the root cgroup's
  `cgroup.procs` and `cgroup.threads` to every process but init and the
  relay. Every move of init or the relay has the root as common ancestor,
  whose `cgroup.procs` the kernel checks for every migration
  (`cgroup_procs_write_permission`), so "starve, then move" (cgroups frozen
  or given a low `cpu.max` before init and the relay are moved in) is
  refused at the move (`proc.tamper`, op `cgroup_move`, denied). A move of
  either by init itself is recorded by `tp_btf/cgroup_attach_task`. As
  defence in depth the relay checks the `0::` lines of `/proc/self/cgroup`
  and `/proc/1/cgroup` every 10 ms and ends itself (Error frame `tamper: …
  moved out of …`) when either changed. Starving the relay through a
  cgroup v1 controller is closed by the controllers being bound to cgroup
  v2: init enables `cpu` (it must come on, or init refuses the start),
  `cpuset` and `pids` for the root's children before the workload starts
  (`memory` and `io` too in Docker mode), and the kernel does not give a
  v1 hierarchy a controller that v2 uses. Of the rest, the v1-only
  freezer is covered by the `freezer.state` refusal above, the guest
  kernel has no v1 memory controller (`MEMCG_V1` is off), and a v1
  `blkio` hierarchy limits only block I/O, which the relay does not
  depend on once it runs (a stall would still end in init's watchdog or
  the host's heartbeat gap). The workload's cgroup
  namespace stays (user decision 2026-12-23), with its side effect: a new
  cgroup v1 hierarchy cannot be created from inside it (the kernel
  refuses that from a non-initial cgroup namespace), so an image that
  mounts one, such as a systemd that wants `name=systemd` on v1, fails
  that mount. The namespace is not what closes v1 starvation, and it is
  no security boundary: guest root can enter the initial cgroup namespace
  through `/proc/1/ns/cgroup` (`setns`) and mount v1 hierarchies there. A
  named hierarchy has no controller. The controllers that have no cgroup
  v2 side stay mountable on v1 from there: `devices`, `net_cls`,
  `perf_event`, `cpuacct`, and on x86_64 `hugetlb`. Moves on a v1
  hierarchy, the relay's and init's included, are allowed and recorded
  nowhere: the move refusal checks the cgroup v2 root's `cgroup.procs`
  and `cgroup.threads` only, and the relay compares only the `0::` line
  of its membership. None of these controllers can stop or starve the
  relay, which is why that is harmless: `devices` (`devices.deny a`)
  refuses only device opens made afterwards, and the relay's vsock and
  its other fds are open before the workload starts and it opens no
  device later; `net_cls` and `perf_event` only tag or count; `cpuacct`
  only accounts; `hugetlb` limits huge pages, which the relay does not
  use. The move refusal itself depends on who writes and on the cgroup
  v2 root's kernfs node, not on the namespace the writer is in. The relay holds its
  own `cpu.weight` at 10000 when the cpu controller is on (Docker mode);
  without it the relay needs and holds none. INIT_TASK is
  noted when the relay loads the sensor (init is its parent).
- At the workload's end init first kills (SIGKILL) and reaps every other
  process, repeating until none is left (bounded at 3 s, else 122), from
  the `/proc` it opened when it started the relay: in disk mode boot moves
  init's `/proc` mount into the image's root. Nothing runs during or after
  the drain. Init then drops any bytes already waiting on the socket and
  sends `E` and a nonce; the relay drains its ring buffer, sends its
  **final heartbeat** (`"final": true`, its `lost` read after the drain),
  waits up to 2 s for the host's Ack of it, and answers `D` and the same
  nonce. Init waits at most 5 s for that answer; only then does it power
  off, so the workload's last actions are in the log (review I3: with
  batched wake-ups up to 20 ms or 1 MiB of records wait in the ring).
- Every stop init makes reports exit code **122** (`MONITOR_STOP_EXIT` in
  init, `runtime::MONITOR_STOP_EXIT` on the host). The relay announces the
  drain in its hello (`"drain": true`, when init passed a socket). With the
  `proc` layer on and the drain announced, a VM that ends on its own was
  monitored to its end only if the final heartbeat arrived; otherwise the
  run is a monitoring failure (state `error`, exit 1): `sensor.dead` (init
  stopped the VM: exit 122; or the VM ended past init's drain, e.g. a
  `reboot(2)` from the workload) or `coverage.missing` (the relay never
  said hello), unless a cause is recorded already. With the final
  heartbeat, the exit code is the workload's own, 122 included. A relay
  that announced no drain (an older init) keeps the old rule: the VM's own
  end explains the relay's.
- PID 1 is protected so guest root can neither skip init's drain nor take
  its end of the control socket: `lsm/ptrace_access_check` refuses attach
  mode against it (ptrace, `/proc/1/mem`, `process_vm_*`, `pidfd_getfd`)
  to every process but the relay; `/proc/1/environ` (init's environment
  holds the boot env, so it may hold secrets) is refused at `file_open`,
  and `/proc/1/fd/*` at `inode_follow_link` and `inode_readlink`. Read-mode
  access that `ps` and `htop` need (`/proc/1/stat`, `status`, `cmdline`,
  `io`, `readlink` of `root`, `cwd`, `exe`) is neither refused nor
  recorded; a path walk through `/proc/1/root` or `/proc/1/cwd` is refused
  (in disk mode, the boot directory under the image's root).
- Host-initiated stops keep the last records too. A graceful stop
  (`nanosb stop`, a stop signal, an in-place restart) sends the relay a
  host `Stop` frame; the relay passes it to init (`S`), init sends the
  workload SIGTERM and SIGKILL 3 s later, and its own kill, reap and drain
  follow; the host waits up to 16 s for the VM to end so (init's worst case
  of 12 s plus margin). The run was monitored to its end only with the
  relay's final heartbeat: a VM that ends during a graceful stop without
  it (init's own 122, or a workload that reboots on SIGTERM) is
  `sensor.dead` ("the guest init stopped the VM during a graceful stop" /
  "the VM ended during a graceful stop without the final drain") and a
  monitoring failure (state `error`, exit 1); a restart then ends the run
  instead of booting again. A collector that does not say within 7 s
  whether the final heartbeat came is a failure as well, recorded by the
  supervisor as `sensor.gap` ("the activity collector did not answer
  within 7 s of a graceful stop's end…"; the same at a VM's own end). A
  forced stop
  (the timeout, the disk quota, `--force`, a second stop) sends a host
  `Drain` frame: the relay sends what its ring holds and a final
  heartbeat, the host waits at most 2 s for it, then kills the VM; without
  it the host records `sensor.gap` ("stopped by the host before the final
  drain"). Records produced after the final heartbeat and before the kill
  (the workload runs on meanwhile, at most about 20 ms) are not sent and
  not counted. A monitoring-failure stop does not wait. A `poweroff` or
  `reboot` from an exec session ends past init's drain: a monitoring
  failure, like a `reboot(2)` from the workload.

Disk mode: watched
directory inodes are resolved after the root switch: `exec-agent boot` hands
the new root to the relay and waits for its ack (§4.4).

### 4.2 Programs (written in Rust with `aya` / `aya-ebpf`)

The eBPF crate lives next to the relay in `guest/crates/` and is built for
`bpfel-unknown-none` (nightly + `rust-src` + `bpf-linker`); the relay embeds
the object with `include_bytes_aligned!`. Programs use CO-RE relocations, so
one object runs on both kernels in scope (6.12 on Linux and macOS, 7.3 on
Windows) and is tested on each.

| Event | Hook | What it records |
|---|---|---|
| `proc.exec` | `tp_btf/sched_process_exec` | pid, ppid, uid/euid, exe, comm, argv (from the new mm, before the new image runs), cwd |
| `proc.exit` | `tp_btf/sched_process_exit` | pid, exit code |
| fork (internal, for ppid/lineage) | `tp_btf/sched_process_fork` | parent/child pid |
| `proc.connect` | `lsm/socket_connect` (attempt, destination) + `fexit` on the connect path for the result; UDP destinations through a sendto/sendmsg hook that returns at once without a destination address (exact attach point: builder's call, held to the overhead gate, since `socket_sendmsg` runs on every socket write) | family, dst ip, dst port, result |
| `proc.priv` | `lsm/task_fix_setuid`, `lsm/task_fix_setgid`, `lsm/capset` | old/new ids, gained root |
| `proc.tamper` | `lsm/bpf`, `lsm/perf_event_open`, `lsm/ptrace_access_check`, `lsm/sb_mount`, `lsm/move_mount`, `lsm/sb_umount`, `lsm/task_kill` (target = relay or init), `lsm/userns_create`, `lsm/task_alloc` (namespace flags passed to `clone`/`clone3`), `fentry` on `ksys_unshare`, `fentry` on the arch syscall wrapper `__{x64,arm64}_sys_io_uring_setup` (records the attempt; `kernel.io_uring_disabled=2` still refuses it) | operation, target, denied or allowed |
| `fs.local.write/unlink/rename` | `lsm/path_unlink`, `lsm/path_rename`, `lsm/path_mknod`, `lsm/path_mkdir`, `lsm/path_rmdir`, `lsm/path_link`, `lsm/path_symlink`, `lsm/path_truncate`, `lsm/path_chmod`, `lsm/path_chown`, `lsm/inode_setxattr`/`inode_removexattr`, `lsm/inode_create`, `lsm/file_open` with write access | op, paths, result |
| remaining audit v1 syscalls | `lsm/socket_bind`, `lsm/socket_accept`, `fentry`/`fexit` on the `setns`, `memfd_create`, `chroot`, `pivot_root`, `reboot` paths (LSM hooks where they exist, e.g. `sb_pivotroot`) | same fields as today's audit events, with result |

- **Watched directories** (same list as audit rule set v1: `/tmp`,
  `/dev/shm`, `/run`, `/etc`, `/root`, `/usr/local/bin`): the relay puts the
  directory inodes into a hash map; file hooks walk the dentry's parents up to
  a fixed bound (builder's call, about 16 levels) and record only when one is
  in the map. Everything else returns at once.
- **The relay's own actions** are skipped by tgid, as audit skipped
  `relay_pid`.
- **Hooks never deny** except the tamper rules in 4.4; all other LSM programs
  return 0 (allow).
- `fentry` is used only where there is no LSM hook, and records only scalar
  arguments or the attempt itself, so there is no user-memory race.
- `exe` and `cwd` at `sched_process_exec` are built by a bounded manual dentry
  walk (`bpf_d_path` is not allowed in that hook), with a `truncated` flag.

Implementation (Task 5, `guest/crates/ksensor-ebpf`, pure parts in
`guest/crates/ksensor-common`):

- **Build.** Nightly (pinned in `guest/crates/ksensor-ebpf/rust-toolchain.toml`)
  with `rust-src` (`-Z build-std=core`) and `bpf-linker` 0.13.0 (same LLVM
  major as that nightly), installed by
  `scripts/ci/install-ksensor-ebpf-toolchain.sh`. `guest/crates/exec-agent/build.rs`
  builds the object for each Linux target with `--cfg bpf_target_arch` set to
  the guest arch (the syscall table and `pt_regs` layout differ) and embeds it
  (`exec_agent::ksensor_object::object()`); other targets get an empty object.
- **CO-RE.** Rust eBPF has no `__builtin_preserve_access_index`, so the object
  carries its own relocation table instead: every kernel struct field it reads
  and every LSM hook argument position is an entry of
  `ksensor_common::kern::SPECS`, resolved by the relay against the running
  kernel's BTF (`ksensor_common::btf::resolve`) and written into the read-only
  global `KOFF` before load (`EbpfLoader::set_global`). The verifier sees the
  values as constants. An entry the kernel lacks fails the load (no guessed
  offsets).
- **Results.** Every recorded syscall has a `sys_exit_<name>` `fexit` on its
  wrapper (`__x64_sys_*` / `__arm64_sys_*`; `umount2` is `umount`). An LSM hook
  (or `fentry`) that runs inside a recorded syscall starts the thread's pending
  record (op from the syscall number in the saved registers); the `fexit` adds
  the result and sends it, or builds the record from the saved registers when
  the call failed before any hook ran. One record per call, failures included.
  `setns`, `memfd_create`, `reboot` and `io_uring_setup` have no LSM hook and
  are recorded by their `fexit` alone (attempt and result). A successful
  exec is recorded by `sched_process_exec`, which cannot take its operation
  from the saved syscall number on x86_64 (the ELF loader rewrites it to
  `execve`, `set_personality_64bit`): `lsm/file_open` notes the open of the
  executable (`__FMODE_EXEC` in `f_flags`) during an `execveat` in `EXEC_AT`, keyed by the
  thread the exec started under (`old_pid`). `lsm/file_truncate`
  joins the table for `ftruncate` and `open(O_TRUNC)`.
- **Watched directories** are keyed by (kernel device number, inode)
  (`ksensor_common::decide::watch_key`): inode numbers alone repeat across
  filesystems (every tmpfs/devtmpfs root is a small number).
- **Never under-record (ruling R8).** The watched decision walks the
  object's own filesystem (`d_parent` to its root, so a chroot, `pivot_root`
  or bind mount of a directory under `/tmp` still counts) and, where the
  hook has a mount, the mounts up to the root of the mount namespace (past
  the task's own root). It decides "not watched" only at the root of a real
  mount namespace (`mnt_ns` set, that namespace's `root`, and not anonymous:
  `seq != 0` on 6.12, `!is_anon` on 7.x) or of a kernel-internal mount
  (`MNT_NS_INTERNAL`: overlayfs layer clones, whose calls were already
  decided on the overlay path the task used). A detached tree (`umount -l`)
  or an anonymous one (`open_tree` clone, `fsmount`) has lost where it was:
  undecided. When it cannot decide (deeper than its bound, a detached or
  anonymous tree, or an inode-only hook on a filesystem other than the
  namespace root) the call is recorded anyway with `truncated`.
- **Failed file calls (rulings R7, R11).** A modifying file call (write
  open/creat/`O_TRUNC`, unlink, rmdir, rename, mkdir, mknod, link, symlink,
  chmod, chown, truncate, xattr) is decided on its resolved object where the
  kernel reaches one: the LSM path hooks, `fexit/may_open` (a write-open
  refused on its target), `vfs_truncate`, `vfs_setxattr`, `vfs_removexattr`,
  or the fd's file for fd-based calls. Many refusals come before any of
  these (a read-only mount's `mnt_want_write`, `may_create_in_sticky`,
  `EISDIR`, `ETXTBSY`, a missing parent, a bad name pointer): a failed call
  that reached no such decision is **recorded**, flagged `truncated`
  (undecided), with the name the caller passed joined to its directory when
  a name helper saw it (`do_filp_open`, `do_unlinkat`, `do_rmdir`,
  `do_mkdirat`, `do_mknodat`, `do_renameat2`, `do_linkat`, `do_symlinkat`,
  `filename_lookup`). A name cannot prove a call outside the watched
  directories (symlinks, magic links, bind aliases, a chroot), so no name is
  used to drop one. The decision is kept per thread (`CALL_STATE`) and
  cleared at the call's exit. One record per call: the first program that
  finds the call starts its record, the syscall's exit adds the result.
- **Mounts inside watched directories (rulings R12, R14, R15).** Tags go where
  mount ancestry is lost, not where mounts attach. Ancestry is lost at a
  `pivot_root`: the new root becomes the namespace root and nothing above
  it can be walked to. `lsm/sb_pivotroot` decides the new root (dentry and
  mount) in the view before the pivot, with the same walks; when it is (or
  may be) under a watched directory it tags the root of the new root's
  mount: a whole filesystem in `WATCHED_SB`, keyed by the address of its
  `struct super_block`; a subtree (a bind of a directory, or of a file) in
  `TAGGED`, keyed by the address of its root's `struct inode`, with its
  superblock noted in `TAGGED_SB`. The value is the
  watched index, or undecided. This covers however the tree got there (a
  new mount, `--bind`, `--rbind` with its submounts, `--move` of a tree, an
  `open_tree(OPEN_TREE_CLONE | AT_RECURSIVE)` clone moved in with
  `move_mount`, a propagation copy at a peer or slave mount), because before
  the pivot its ancestry is intact; there is one tag per pivot. A walk that
  reaches a tagged root counts as under that directory (cut path), or as
  undecided: the physical walk checks `WATCHED_SB` at a filesystem root and,
  on a filesystem listed in `TAGGED_SB` (one lookup per walk), `TAGGED` at
  every component, so a write through any other path to a tagged tree (the
  bind's source, ruling R15: audit's tree watches recorded it too) is found;
  the mount walk checks both at every mount root. Untagging is by
  identity, so a tag can only be removed for its own filesystem: `lsm/sb_free_security` removes the `WATCHED_SB` entry of
  that superblock address (a device number would be released by
  `kill_anon_super` before the RCU-delayed free and could already belong to
  a new, tagged superblock; it also drops the superblock's `TAGGED_SB`
  entry), and `lsm/inode_free_security` removes the `TAGGED` entry of the
  freed inode by its address, whatever its type (a filesystem's inodes are
  all freed before its superblock; a mount's root is pinned while mounted,
  so an address is never reused under a live tag). If
  a tag cannot be stored (a table is full), a sticky overflow flag, set once
  with an atomic exchange, makes every "not watched" answer undecided
  (recorded), and exactly one `proc.tamper` record (`op` mount, `arg` all
  ones) reports it. At start the relay tags the mounts that already exist
  inside watched directories (namespaces that pivoted before the sensor
  started keep a tag through the same superblock); only the kernel knows
  the superblock address, so it does so by `statfs(2)` of each mount point
  while `TAG_REQ` holds the watched index + 1 (`lsm/sb_statfs` tags that
  mount's root, a directory or a file, and consumes the request).
- **Relay (Task 6, `exec-agent monitor`).** Loads with aya 0.14
  (`EbpfLoader::override_global("KOFF", ..)`; the newest aya whose MSRV the
  repository toolchain meets). It refuses to load when any `KOFF` entry is
  unresolved, when neither `mnt_namespace.seq` nor `.is_anon` exists, or
  when a field the programs read as a scalar has another size in the
  kernel's BTF (`ksensor_common::kern::READ_SIZES`,
  `btf::field_sizes`), and when the object's programs differ from the plan.
  `RELAY_TGID` and the map ids in `SENSOR_IDS` are written before anything
  is attached; each program id and link id is added right after its load
  and attach.
- **Syscall exits that never run.** On the 6.12 aarch64 guest an `fexit` on
  `__arm64_sys_bpf`, `__arm64_sys_finit_module` and
  `__arm64_sys_delete_module` attaches but never runs: arm64 keeps ftrace
  records of overridden weak functions, so the symbol's range holds several
  records and the trampoline can land on a dead one. `bpf()` is finished by
  `fexit/__sys_bpf`. `finit_module` and `delete_module` (modules are
  compiled out; their stubs return -ENOSYS inline and call nothing that
  can be traced) are finished by `tp_btf/sys_exit` (program
  `sys_exit_modules`), filtered to these two syscall numbers and returning
  at once for every other one (user decision D2, 2026-12-22; measured on
  aarch64: no overhead distinguishable from noise). It replaces their
  wrapper `fexit` programs, so a call is never finished twice. Rejected:
  leaving them unrecorded; a libkrunfw kernel patch.
  **Amendment of D2 (user decision 2026-12-23: "fexit on x86_64").** On
  x86_64 the tracepoint cost 51–100 ns at every syscall exit (and switched
  the syscall-tracepoint slow path on for every task), so the x86_64
  object finishes the two calls with `fexit` on `__x64_sys_finit_module` /
  `__x64_sys_delete_module` (`sys_exit_finit_module`,
  `sys_exit_delete_module`; `ksensor_common::programs::X86_64_SYS_EXITS`),
  whose run counts `ksensor-runcount.sh` checks; the aarch64 object keeps
  `sys_exit_modules` (`AARCH64_HOOKS`). Each object has one finishing
  program per call.
  `runtime/scripts/ci/monitoring/ksensor-runcount.sh` checks every exit
  program's run count.
- **Program list and attach points:** `ksensor_common::programs`.

### 4.3 Transport and loss accounting

- Programs write fixed-layout records to one `BPF_MAP_TYPE_RINGBUF`
  (size: builder's call, start at 8 MiB, tuned by the flood test).
- **Batched wake-ups** (user decision D1, 2026-12-22): records are
  submitted with `BPF_RB_NO_WAKEUP`; a record forces a wake-up only once
  1 MiB waits in the ring (`ksensor_common::wake`). The relay's `poll`
  sleeps at most 20 ms (or until the next heartbeat is due, if sooner), so
  records reach the host within about 20 ms and heartbeats keep their
  2 s period. Measured on aarch64 (Task 8): a wake-up per record cost
  ~1 200 relay wake-ups/s (each an IPI and a VM exit) and +17 % on a C
  build; batched, +2.4 %. Loss accounting is unchanged (only a failed
  reserve loses a record, and it is counted in `lost`).
- A reserve failure increments a per-CPU `lost` counter; the relay reports it
  in every heartbeat, and the host emits `sensor.lost` as today.
- Relay → host stays vsock port 1025 with the same framing
  (`nanosb_protocol::activity_relay`). The hello moves to `{"v":2,...}`; the
  `Record` payload becomes `[frame u64][record type u16][fixed binary
  record]` instead of audit text. The host refuses v1 relays (no fallback).
- Host: `nanosb_monitor::audit::AuditParser` is replaced by
  `nanosb_monitor::ksensor` (binary record → the same `RawEvent`s). The
  "degraded after first root gain" marking is dropped: guest root can no
  longer blind the sensor or forge its records, so root gain alone no longer
  makes later events untrustworthy. `proc.priv` with gained root stays for
  detection. *My call.* The fuzz target
  `audit_records` becomes `ksensor_records`.
- One connection per boot (a restart accepts the new boot's relay),
  heartbeats every 2 s, `sensor.dead` on disconnect.
- **The host fails closed (Task 7).** Directory mode has no guest-side
  hold-back, so with the `proc` layer on the supervisor stops the sandbox
  (state `error`, exit code 1, `LayerUnavailable(proc)` message in
  `supervisor.log`) on an Error frame (any text), no hello and first
  heartbeat within 30 s of the VM's start, the stream ending while the VM
  runs (5 s grace for the guest's own shutdown), 6 s without a heartbeat
  (records do not count), a refused or second hello, a broken frame, a
  frame-number gap, another connection on the relay port, or fewer
  programs attached. Deadlines are checked every 250 ms. A VM that exited
  on its own wins over a failure.
  The cause is recorded first (`sensor.dead`, `coverage.missing`,
  `sensor.gap`, `sensor.spoof`); paused time does not count, nor up to
  60 s while the host itself is behind the stream (bytes it has not read
  yet: the heartbeats wait behind the records it is still recording,
  after a flood of calls; evasion-e2e on x86_64). Details:
  `docs/protocol/activity-relay.md` "Host behaviour".
- `sensor.lost` (`source: proc`): increases of the heartbeat's `lost`
  (`reason: "kernel"`), the host's exe map (`"exe map full"`) and the
  kernel's watched-mount table overflow record (`"watched-mount table
  full"`).
- Record layouts (ABI 1): `guest/crates/ksensor-common` crate docs; wire
  and event mapping: `docs/protocol/activity-relay.md`. The hello is
  `{"v":2,"arch":..,"pid":<relay tgid>,"abi":1}`; the heartbeat status is
  `SensorStatus { lost: u64, ringbuf_bytes: u32, programs: u32 }`.

### 4.4 Tamper protection (replaces audit's lock)

LSM programs deny, for every process except the relay (tgid in a map set
once at load, before `lsm/bpf` is attached; the map itself is
write-protected by the same rules):

- `bpf()`: program detach / link detach / link update on the sensor's links;
  `BPF_PROG_GET_FD_BY_ID`, `BPF_LINK_GET_FD_BY_ID`, `BPF_MAP_GET_FD_BY_ID` for
  the sensor's objects; any access to the sensor's maps; loading LSM, tracing
  (`fentry`/`fexit`, `tp_btf`, kprobe), `BPF_PROG_TYPE_EXT` (freplace) or
  perf-event program types. **Allowed:** everything
  else, in particular `BPF_PROG_TYPE_CGROUP_DEVICE` and other cgroup
  programs that runc/Docker use.
- `task_kill` targeting the relay, and `ptrace_access_check` targeting the
  relay, or init (PID 1, which drains the relay at the workload's end) in
  attach mode, with `/proc/1/environ` and `/proc/1/fd/*`; also
  `file_send_sigiotask` (a SIGIO owner signal such as `F_SETSIG=SIGKILL`),
  `task_prlimit` (`RLIMIT_CPU`), `task_setscheduler`, `task_setnice` and
  `task_setioprio` aimed at the relay (ruling R9).
- Loading `STRUCT_OPS` programs (sched_ext could starve the relay).
- `perf_event_open` for kernel tracing.
- Writes to `/sys/fs/bpf` and the relay's `/proc/<pid>/` control files
  (`oom_score_adj` included).
- Opening for write, or writing, a cgroup v2 control file that could kill,
  freeze or starve a cgroup holding the relay or init, or any cgroup v1
  `freezer.state` (`lsm/file_open`, at open only; list in §4.1;
  the kernel sends a `cgroup.kill` SIGKILL itself, so `task_kill` never
  sees it). A cgroup move of the relay or init has no LSM hook: it is
  recorded (`cgroup_move`), and the relay ends when moved out of its own
  cgroup (§4.1).

Each denial is recorded as `proc.tamper` with `denied: true`. Denials
without a syscall of their own use the denial-only ops `protected_write`
(bpffs, `/proc/<relay>/` or cgroup kill/freeze writes), `prlimit64`, `sched_setscheduler`,
`setpriority`, `ioprio_set` and `fcntl` (`ksensor_common::op::DENIAL_ONLY`).

Disk mode: only the relay writes the sensor maps, so `exec-agent boot` does
not fill the watched-inode map itself. Boot connects to the relay first
thing, before its setup (ruling R17); right after the root switch it sends
the new root's directory fd on that connection (`SCM_RIGHTS`, one byte) and
waits for the relay's one-byte ack before anything else in the new root,
and before the workload. The relay resolves the watched paths inside that
fd (`openat2` with `RESOLVE_IN_ROOT`), refills the map, enters the new root
and tags the mounts inside watched directories there. *Implementation
(Task 6):* init (libkrun fork) starts the relay and boot as siblings and
passes no socket between them, so the relay listens on the abstract unix
socket `@nanosb-ksensor-root`, as its first step (before the host's Ack and
the sensor load, so boot reaches a late relay sooner); only init and the
relay run until its ready byte. Both sides fail closed (rulings R16, R17):

- *Relay:* the first connection decides, and it must arrive within 30 s of
  the ready byte. A peer that is not a root process running the relay's
  own executable (`SO_PEERCRED` uid 0 and the peer's `/proc/<pid>/exe` is
  the relay's file, checked through a `/proc` fd opened before boot moves
  `/proc`) is an Error frame and the relay's exit; the listener closes
  after that first connection. Once boot is verified the relay waits for
  the root without a deadline, however long boot's setup takes (overlay,
  users, shares, workspace clone); the connection closing before the root,
  or a failed handoff, is an Error frame and an exit. So is a ready byte
  init no longer waits for (`EPIPE`: init gave up after its 30 s wait and
  stopped the VM; with an older init the workload may already run).
- *Boot:* when the relay is configured (`KRUN_MONITOR` on the kernel
  command line) the workload starts only after the relay's ack. A relay
  that does not listen yet is retried with backoff for up to 60 s; then,
  or on any failed handoff (rejected, no ack within 60 s of sending the
  root), boot exits and the sandbox start fails. Only when the relay is not
  configured may boot go on without a handoff.

Measured on macOS (aarch64, 6.12.76, 5 runs): exec to ready byte 0.72 s
(host Ack 1 ms, BTF read and `KOFF` 25 ms, object load 37 ms, program
loads and verification 0.59 s, attaches 0.06 s for 120 programs, watched
dirs and start-up tags 2 ms), well inside init's 30 s wait. Detaching the
programs when a relay exits takes about 20 s; the Error frame is sent
before.

The relay sets its own `oom_score_adj` to −1000. Kernel modules and kexec are already off in
the firmware; `/dev/mem`, `/dev/port`, `/proc/kcore`, debugfs stay off.
If the relay still dies, init stops the VM (§4.1) and the host records
`sensor.dead`.

Every relay fail path (`connect_overdue`, a `poll` error, a failed root
handoff, the `error` test hook) first sends the records still in the ring,
then the Error frame; a drain that cannot be sent still ends in the Error
frame (its text says the records were not sent).

### 4.5 Firmware overlay

`enable-activity-audit.py` / `check-activity-audit-config.py` are replaced by
`enable-activity-ebpf.py` / `check-activity-ebpf-config.py` (and the marker
`libkrunfw.activity-audit` by `libkrunfw.activity-ebpf`;
`runtime::firmware::activity_audit_supported()` becomes
`kernel_sensor_supported()`).

The marker carries the overlay's revision: the kernel version, then
`overlay-revision=<N>` (`OVERLAY_REVISION` in `enable-activity-ebpf.py`,
written by `write-netfilter-marker.sh`; `EBPF_OVERLAY_REVISION` in
`runtime::firmware`). The runtime needs revision 2 or later (revision 2
keeps `RT_GROUP_SCHED` off, below); a marker without the line is revision
1. On a firmware with no marker or an earlier revision the `kernel_sensor`
capability is not advertised and a sandbox with the `proc` layer on is
refused at create, with the layer and the cause named ("…overlay is too
old (…overlay revision 1, this runtime needs 2); rebuild the firmware…"),
instead of the guest init stopping every monitored VM at boot.

Turned on (with their Kconfig dependencies, which the `--built` check
verifies survived `olddefconfig`): `SECURITY` (off on aarch64 today),
`BPF_LSM`, `bpf` added to `CONFIG_LSM`, `SECURITY_PATH` (the `path_*`
hooks) and `SECURITY_NETWORK` (the `socket_*` hooks), `BPF_JIT`, `BPF_JIT_ALWAYS_ON`,
`PERF_EVENTS`, `UPROBES` + `UPROBE_EVENTS` (because `BPF_EVENTS` needs kprobe
or uprobe events and `KPROBES` stays off), `BPF_EVENTS`, `TRACEPOINTS`,
`FTRACE`, `FUNCTION_TRACER`, `DYNAMIC_FTRACE` with direct calls
(`DYNAMIC_FTRACE_WITH_DIRECT_CALLS`; on arm64 via
`DYNAMIC_FTRACE_WITH_CALL_OPS`) for `fentry`/`fexit`, `DEBUG_INFO` (DWARF,
not `DEBUG_INFO_REDUCED`) and `DEBUG_INFO_BTF` with `SYSFS` so
`/sys/kernel/btf/vmlinux` exists. BTF needs `pahole` in every firmware
build: CI images, `build-all.sh`, the macOS builder, and the Windows build
in `nanosanbox-win`.
Turned off: `AUDIT`, `AUDITSYSCALL` (no longer needed).
Kept off: `MODULES`, `KEXEC` (every kexec path: `KEXEC` and `KEXEC_FILE`), `DEVMEM`, `DEVPORT`, `PROC_KCORE`,
`MAGIC_SYSRQ`, `DEBUG_FS`, aarch64 `COMPAT`, `KPROBES` (not needed), and
`RT_GROUP_SCHED` (on in the x86_64, SEV and TDX configs upstream): with it
the relay's realtime tick thread and the cgroup v2 `cpu` controller
exclude each other (§4.1). The Windows firmware build in `nanosanbox-win`
carries copies of these scripts and must follow.
The `--built` check fails if any of these is wrong. The firmware size growth
from BTF is measured and recorded in the report.

Firmware without the new marker has no kernel layer. A sandbox with `proc`
on (the default) refuses to start, with a message naming the layer, the
missing firmware marker and the fix (update the runtime, or set
`monitor.layers.proc: false`).

`GUEST_SYSCTLS` keeps `kernel.unprivileged_bpf_disabled=1`.

## 5. Design: per-layer settings

### 5.1 The layers

| Layer | What it records | Collected by |
|---|---|---|
| `net` | network flows | host virtio-net tap |
| `fs` | shared-folder file activity | host virtiofs tap |
| `proc` | processes, connections, privilege, tamper, guest-local file changes | the eBPF sensor |
| `exec` | exec requests and their results through the exec channel | host recording proxy |
| `pty` | terminal input/output (redacted) | host recording proxy |
| `console` | guest console output (redacted) | supervisor |

### 5.2 Settings

`sandbox.yml`:

```yaml
monitor:
  enabled: true            # master switch, unchanged
  layers:                  # new; every layer defaults to on
    net: true
    fs: true
    proc: true
    exec: true
    pty: true
    console: true
```

**A layer that is on must run** (user decision 2026-12-21): if any layer
that is on cannot run (old firmware, missing tap, sensor failed to load),
the sandbox refuses to start and the error names the layer and why. Nothing
ever runs with less monitoring than its settings say. `require` therefore
has no purpose and is removed; files, specs and policies that still contain
it keep loading, it is ignored, and a deprecation warning is logged once.

- `layers` is added to `MonitorDef` (sandbox), `runtime::config::MonitorConfig`
  and the protocol `MonitorConfig` (`SandboxSpec`), with serde defaults so
  existing files and specs keep working unchanged.
- The existing `pty` field stays as an alias for `layers.pty` (a conflict
  between the two is a config error). Its front-door default rule (`None` =
  decided by the front door) moves to `layers.pty`.
- A layer that is off is **not collected at all** (the tap is not attached,
  the sensor is not loaded, the proxy does not record), so turning it off
  also removes its cost.
- The first event, `monitor.config`, records which layers are on and off, so
  a reader of the log can tell "nothing happened" from "not recorded".
- The hash chain, redaction and the log itself are not layers: they always
  apply while `enabled` is true.

### 5.3 Who decides

The person launching the sandbox decides, through the sandbox's own
settings. The host policy file (`NANOSB_MONITOR_POLICY`) becomes defaults
only:

- `enabled`, `pty`, `require` and `min_max_size_bytes` as **floors** are
  removed. A policy may instead set default `layers` and `max_size_bytes`,
  which apply only where the sandbox does not set them.
- `redact_patterns` stays additive (it only removes secrets from the log; it
  never turns monitoring on or off). *My call — the user can overrule.*
- A policy file that still contains the old floor fields keeps loading:
  those fields are read as defaults and the supervisor logs a deprecation
  warning once.

### 5.4 Front doors

- Local: `sandbox.yml` and the `SandboxConfig` defaults.
- Node agent and shim: the `SandboxSpec` `monitor.layers` field.
  `docs/protocol/sandbox-spec.md` and `sandbox-spec.schema.json` gain it; the
  cloud and shim repositories need no change to keep working (all layers
  default to on) and can expose the field later.
- No new CLI flag. `nanosb activity status` (or the existing status output)
  shows which layers ran.

## 6A. Windows: network and file taps (user decision 2026-12-21)

Today the Windows `krun.dll` is built in `nanosanbox-win`
(`deps/build-libkrun.ps1`) from **upstream** libkrun at a pinned commit plus
six patches in `deps/libkrun-patches/`. None of the fork's monitoring
commits (`be8be873` network tap, `45d236e3` `KRUN_MONITOR` relay hook,
`4fb8691a` root-owned user file, `318bec16` file tap) reach Windows, so a
Windows sandbox has no network layer, no file layer and no way to start the
kernel sensor. The user chose to build the Windows taps rather than default
those layers off on Windows.

- **Windows builds from the fork.** A new fork branch `nanosandbox-windows`
  = the `nanosandbox` branch + the six Windows patches as commits (moved
  out of `nanosanbox-win`; AGENTS.md: libkrun changes live in the fork).
  `build-libkrun.ps1` points at the fork and that branch's pinned commit
  with `-NoPatches`; `deps/libkrun-patches/` is removed. Whether the two
  branches can later merge into one is left to the builder.
- **Transport.** The Unix taps write datagrams to a `socketpair(AF_UNIX,
  SOCK_DGRAM)` fd. Windows has no `AF_UNIX` datagram sockets, and a Winsock
  `SOCKET` does not fit the `c_int` fd argument. New fork entry points
  `krun_set_net_audit_socket(ctx, u64)` and `krun_set_fs_audit_socket(ctx,
  u64)` (Windows only) take a **connected loopback UDP socket** created by
  the supervisor; the datagram format (KNA1 / KFA1) is unchanged, so the
  host decoders are reused as they are. A connected UDP socket only accepts
  datagrams from its peer address, whose port the supervisor owns.
- **Host side.** `NetCollector` and `FsCollector` get a Windows receive
  path (the same parsers); `nanosb-win-vmm` gains the attach calls; the
  `cfg(unix)` gates on the taps become `cfg(any(unix, windows))`.
- **Kernel sensor on Windows** needs the `KRUN_MONITOR` hook, which comes
  with the fork switch (including the fail-closed init of §4.1, fork branch
  `feat/init-wait-relay`), plus the eBPF firmware overlay in the Windows
  `libkrunfw` build (§4.5).
- **Verification:** the network-tap and file-tap live checks, ported to the
  Windows test VM (normal user), must PASS, next to the sensor checks in §7.
- **Outward steps** (pushing the fork branch, the `nanosanbox-win` PR, the
  `nanosb-win-vmm` pin bump here) need the user's go-ahead when reached.

## 6. What is removed

- Guest: `audit_rules.rs`, the audit-netlink code in `monitor.rs`, the
  audit-lock step in `exec-agent boot`.
- Host: `crates/monitor/src/audit.rs`, the audit fuzz target, the
  `activity_audit` capability name (replaced by `kernel_sensor`, advertised
  on the same hello version rules).
- Firmware: the audit overlay, its check script and marker, in this repo, in
  both workflows, both installers, the runtime bundle, the provisioner and
  its 7 embeds, and the copies in `nanosanbox-win`.
- Docs: the audit sections of the design, the spike B/C reports get a
  "superseded by eBPF" note (kept as history).

## 7. Verification (definition of done)

Every item PASS on Linux/KVM x86_64 (CI `monitoring-linux.yml`), on
aarch64 (Apple Silicon) and on Windows (the test VM, run as the normal
user); SEV, TDX and riscv64 firmware build and pass `--built`:

0. Parity: a test drives every syscall in audit rule set v1, successful
   and failing, and checks one event each with the right result.
1. `proc-e2e`: the same 13 checks (exec argv, connect, unshare, io_uring,
   redaction, relay kill → `sensor.dead`, …) against the eBPF sensor.
2. New `ksensor-tamper-e2e`: as guest root, try to detach the programs, read
   or write the sensor maps, load a tracing program, kill and ptrace the
   relay, mount over `/sys/fs/bpf` — every attempt denied and recorded. Detaching and map access need an fd of a sensor link or map;
   the only way to get one is `BPF_*_GET_FD_BY_ID`, so the check asks for
   every BPF object on the guest and requires that none is handed out (the
   refused programs and links number exactly the sensor's attached
   programs). A detach itself is then unreachable and not attempted.
3. Docker run and build inside the guest still work (`toolchains-e2e`).
4. Evasion suite, flood accounting (`sensor.lost` equals the kernel's lost
   counter), 32-bit binaries. Relay failures (`relay-failure-e2e`): every
   test hook ends in state `error` with the cause recorded; a relay that
   never becomes ready (`nohello`, `early`, `nofifo`: a refused realtime
   tick thread, and `initwait`, where the frozen supervisor leaves only
   init's own 30 s deadline) means the workload never runs, and so does
   an init that cannot enable the `cpu` controller (`nocpu`); a relay
   that exits, or ends like an uncatchable
   SIGKILL (`vanish`), stops the VM within 1 s of its end. The
   end-of-workload drain (`drain-e2e`, 20 runs per rootfs mode): the last
   write before `exit` is in the log. Guest root against the relay and init
   (`relay-stop-e2e`): a cgroup move, `cgroup.kill`, `cgroup.freeze` and an
   `oom_score_adj` write are refused or end the relay; ptrace-class access
   to PID 1 is refused; a background process is killed and reaped before
   the drain; a `reboot(2)` from the workload is a monitoring failure; a
   workload's own exit 122 is not. Cgroups (`relay-cgroup-e2e`): the
   workload sees only its cgroup namespace; the relay's tick thread is
   `SCHED_FIFO` 1 and the `cpu` controller is on for the workload's
   cgroups; moves of init and the relay into frozen cgroups are refused;
   the `docker:dind` entrypoint and a refused cgroup v1 mount leave the
   relay running. A relay that stops ticking (`relay-failure-e2e`, hook
   `freeze`) is stopped by init's watchdog 2 to 3.5 s later.
   Host stops (`host-stop-e2e`): a graceful stop and an in-place restart
   end the workload through init and drain; a timeout and a second stop
   drain on the host's request; a relay that cannot drain is a recorded
   `sensor.gap`.
5. Overhead ≤ 5 % on the realistic workload and exec-throughput loss ≤ 3 %,
   in every one of 3 rounds of fresh sandboxes (`SENSOR_OVERHEAD_ROUNDS`),
   with the per-round values, their mean and spread reported, measured with
   the shipped (release) `nanosb`: a debug supervisor's per-event host cost
   (about 270 µs on the 4-core x86_64 runner) competes with the guest's
   vCPUs and is not what users run. The throughput loss of a round is
   taken from paired runs: each run streams every variant back to back in
   rotating order, and the round's figure is the median of the per-run
   ratios t_v / t_base over 21 runs (two identical sandboxes differed by
   up to ±10 % per round with medians of 11 unpaired runs on the shared
   runner), with the other sandboxes paused while one streams (idle VMs
   shared the 4-core host with the measured one); the limit and the
   rounds are unchanged. CI runs every
   check of this list in both rootfs modes (`monitoring-linux.yml`, one job
   per mode). `ksensor-profile.sh` (informational) splits the overhead: the
   same workloads in one proc-off guest with nothing loaded, with the
   workload in a cgroup with the init's controllers, with every program
   attached (`ksensor-runcount`'s profile mode: ring buffer drained, nothing
   forwarded), and both; plus each program's run count and run time.
6. Layer settings: one sandbox per layer turned off proves no events of that
   layer, no cost from it, and `monitor.config` shows it off; a layer
   that is on but unable to run refuses the start with the layer named; old
   `sandbox.yml` / spec / policy files (with `require`, `pty`, policy
   floors) load unchanged.
7. Unit, fuzz (`ksensor_records`, `relay_frames`), clippy, fmt, the guest
   agent's own tests.
8. Docs: this design, the main design §6, roadmap, `README.md`,
   `runtime/README.md`, `AGENTS.md` (overlay section), protocol docs, and the
   web docs (`content/docs/cli/configuration.md` for `monitor.layers`, the
   architecture page for the sensor).

   Directory mode on a Linux host running as an unprivileged user (CI's
   x86_64 runner): libkrun's Linux virtiofs server could not chown, so the
   guest saw host uids (the root-owned workload-user file stayed owned by
   the host user) and chown failed. User decision 2026-12-23: "Fork
   change": the Linux server keeps the guest's ownership in the
   `user.containers.override_stat` xattr like the macOS server (fork
   branch `feat/linux-virtiofs-override-stat`, commits `9b03eb93` and
   `e207d8be` (symlinks, fifos and device nodes: in the server's memory,
   one VM run) and `81b90379` (`trusted.*` kept as
   `user.virtiofs.trusted.*`, for overlayfs in the guest) and `666bdf6c`
   (the guest's mode in the override, owner access on the host) and
   `31e6e523` (review fixes: the root share is root's where no owner is
   kept, host modes there exactly 0600 / 0700, a host file system without
   `user.*` xattrs refused as the root, setuid/setgid cleared as the guest
   expects) and `e506c631` (an existing name answers ESTALE on create; a
   read-only root share without xattrs is served), merged into
   `nanosandbox` as `e506c631` on 2026-12-24;
   `runtime/scripts/patches/README.md`), and the runtime writes it for
   image files when it extracts as an unprivileged Linux user (host modes
   0600 / 0700) and for what it makes for the workload (home and working
   folders `uid:gid:755`, `/.nanosb_user.json` `0:0:444`, its `agent`
   share `0:0:700`). Project and agent-state mounts keep the host user's
   owner where none is kept; each stat there opens and closes the file on
   the host (about 1.1 µs per lookup; host file watchers see one event per
   stat). Behaviour and cost: `runtime/README.md` "Directory mode".

## 8. Left to the builder

- Ring-buffer size, parent-walk depth, record layouts (fixed, versioned,
  little-endian), exact `aya` version.
- How the relay reads argv safely within verifier limits (bounded copy, e.g.
  the first 32 arguments / 4 KiB, with a `truncated` flag as today's
  `MAX_ARGS`).
- Whether `exec` and `pty` share the proxy switch internally.
- The order of the work and how it is split into commits.
