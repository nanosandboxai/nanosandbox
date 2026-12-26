# Windows live verification (WIN-68)

**Date:** 2026-12-13
**Release under test:** the `release-windows-amd64` artifact of the
"Release (Windows)" run
[49143681761](https://github.com/nanosandboxai/nanosandbox/actions/runs/49143681761)
on `feat/windows-platform-seam` at `c13f800` (PR #359), `nanosb 0.3.0`
**Result:** every item PASS. The one failure this run found (`--config <file>`
started from the directory that holds the file, [section 9](#9-found-and-fixed)) was
fixed and re-verified; Claude sign-in BLOCKED on credentials.

This is the Windows counterpart of [`live-verification.md`](live-verification.md)
(macOS) and [`live-verification-linux.md`](live-verification-linux.md) (Linux):
every visible CLI command, every global flag and every helper capability,
exercised against real WHP microVMs from a release install, with the exact
command, the expected result, the captured output and the verdict.

## 1. Machine and how "clean" was achieved

| Fact | Value |
|---|---|
| Machine | the project's Azure test VM (`Standard_D4s_v6`, 4 vCPU, 16 GiB, nested virtualization) |
| OS | Microsoft Windows 11 Pro, build 26200 |
| Windows Hypervisor Platform | enabled (`nanosb-win-setup check`: `hypervisor_platform: pass`) |
| Security context | `nanosbwin11\nanosbadmin`, **Medium** integrity (UAC-limited token, Administrators deny-only); every result below comes from this context |

The VM is not a factory-fresh Windows install: it also carries the project's
development toolchains (Rust, MSVC Build Tools, Git, the SDK example kit in
`C:\dev`). What makes the run clean is that **nanosb ran only from the release
install**:

- the four release files (`nanosb-windows-amd64.zip`, its `.sha256`,
  `install.ps1`, `uninstall.ps1`) were downloaded from the CI run with
  `gh run download 49143681761 -n release-windows-amd64` and copied to the VM
  unchanged (SHA-256 checked on arrival);
- `install.ps1` installed them into a **new** home, `C:\nsb-verify-20261213\home`
  (`NANOSB_HOME`), with `-NoPath`;
- every step ran in a fresh `powershell -NoProfile` process whose environment
  was reduced to a plain logon's variables
  ([`clean-env.ps1`](../scripts/release/windows/live-verification/clean-env.ps1)):
  no `NANOSB_DEPS_DIR`, `NANOSB_GUEST_BIN_DIR`, `NANOSB_RUNTIME_BIN`, no
  Cargo/Rust/MSVC variables, and a `PATH` of
  `<home>\bin;C:\Windows\system32;C:\Windows;...;C:\Program Files\Git\cmd`
  (Git is there for the project workspace checks). Each transcript starts with
  the evidence:

```
whoami: nanosbwin11\nanosbadmin  integrity: Medium Mandatory
OS: Microsoft Windows 11 Pro build 26200
NANOSB_* env: NANOSB_HOME=C:\nsb-verify-20261213\home
PATH: C:\nsb-verify-20261213\home\bin;C:\Windows\system32;C:\Windows;C:\Windows\System32\Wbem;C:\Windows\System32\WindowsPowerShell\v1.0;C:\Windows\System32\OpenSSH;C:\Program Files\Git\cmd
PS> (Get-Command nanosb).Source -> C:\nsb-verify-20261213\home\bin\nanosb.exe
```

Two kinds of evidence are recorded:

1. **The transcript**
   ([`verify.ps1`](../scripts/release/windows/live-verification/verify.ps1),
   parts `install`, `cli`, `docker`, `uninstall`, `config-cwd`): plain
   `nanosb` calls with an assertion each. 123 checks.
2. **The repository's Windows live suites, pointed at the install**
   ([`suites.ps1`](../scripts/release/windows/live-verification/suites.ps1)):
   the test harnesses were built from `c13f800` on the VM
   (`cargo test -p nanosb-client --test <suite> --no-run`) and run as the
   normal user in the same clean environment with only
   `NANOSB_BIN=<home>\bin\nanosb.exe` and
   `NANOSB_RUNTIME_BIN=<home>\bin\nanosb-runtime.exe` set, so the harness is
   from the source tree but every binary under test is the release one.

## 2. Release assets

| File | SHA-256 |
|---|---|
| `nanosb-windows-amd64.zip` | `aa76527344c84341193939df73860e3084509b494344c6507b740430e3e594ab` |
| `install.ps1` | `e204829823b01184c62494936c09c45675ad6283ad205f99a3921eb6558bebc6` |
| `uninstall.ps1` | `a4bf24f9f07ec25832cbd321bdba7b88f80936360f7d20667207ccbf8aca7487` |

The zip's `bin\`: `nanosb.exe`, `nanosb-runtime.exe`, `nanosb-win-setup.exe`,
`krun.dll`, `libkrunfw.dll`, `libkrunfw.docker-netfilter`, `gvproxy.exe`,
`krun-init`, `exec-agent`.

## 3. Install, `nanosb-win-setup`, `nanosb doctor`

| Check | Command | Expected | Actual | Result |
|---|---|---|---|---|
| checksum | `(Get-FileHash -Algorithm SHA256 nanosb-windows-amd64.zip).Hash` vs `nanosb-windows-amd64.zip.sha256` | equal | both `aa765273...e594ab` | PASS |
| install | `powershell -ExecutionPolicy Bypass -File install.ps1 -Source .\nanosb-windows-amd64.zip -NoPath` | exit 0, 9 files, machine ready | `installed 9 files into C:\nsb-verify-20261213\home\bin` ... `nanosandbox is installed and this machine is ready.` (exit 0) | PASS |
| install record | `<home>\install.json` | 9 files, `added_path=false`, `created_home=true` | as expected | PASS |
| `-NoPath` | user `PATH` before/after | unchanged | unchanged | PASS |
| on `PATH` | `(Get-Command nanosb).Source` | the install | `C:\nsb-verify-20261213\home\bin\nanosb.exe` | PASS |
| setup check | `nanosb-win-setup check` | all PASS, exit 0 | 5 x `[PASS]`, exit 0 | PASS |
| setup check (deps, disk) | `nanosb-win-setup check --json --deps <home>\bin --home <home>` | 7 checks pass | `windows_build`, `arch`, `firmware_virtualization`, `hypervisor_platform`, `whp_partition`, `deps`, `disk`: pass | PASS |
| doctor | `nanosb doctor` | 8 checks, `Ready to run sandboxes.` | see below | PASS |
| doctor JSON | `nanosb --format json doctor` | `"ok": true` | `"ok": true`, `"platform": "windows"`, 8 checks pass | PASS |

```
PS> powershell -ExecutionPolicy Bypass -File install.ps1 -Source .\nanosb-windows-amd64.zip -NoPath
  installed 9 files into C:\nsb-verify-20261213\home\bin
  [PASS] Windows 11: Windows 10.0 build 26200
  [PASS] x64 processor: native x64
  [PASS] Virtualization enabled in firmware: hypervisor running (implies firmware virtualization)
  [PASS] Windows Hypervisor Platform: enabled, hypervisor present
  [PASS] Create a VM partition (as this user): created and deleted a WHP partition
  [PASS] Runtime dependencies: krun.dll, libkrunfw.dll, gvproxy.exe present in C:\nsb-verify-20261213\home\bin
  [PASS] Free disk space: 137.8 GiB free at C:\nsb-verify-20261213\home
  nanosandbox is installed and this machine is ready.

PS> nanosb doctor
  Checking runtime prerequisites...
    [✓] Windows 11: Windows 10.0 build 26200
    [✓] x64 processor: native x64
    [✓] Virtualization enabled in firmware: hypervisor running (implies firmware virtualization)
    [✓] Windows Hypervisor Platform: enabled, hypervisor present
    [✓] Create a VM partition (as this user): created and deleted a WHP partition
    [✓] Runtime dependencies: krun.dll, libkrunfw.dll, gvproxy.exe present in C:\nsb-verify-20261213\home\bin
    [✓] Free disk space: 137.8 GiB free at C:\nsb-verify-20261213\home
    [✓] Guest init: krun-init present in C:\nsb-verify-20261213\home\bin
  8 checks passed, 0 errors, 0 warnings
  Ready to run sandboxes.
    Logs: C:\nsb-verify-20261213\home\logs
```

The failure path of `doctor` (support files missing: `"ok": false`, the
`deps` check names `install.ps1` as the fix, exit 1) is covered by
`windows_cli_live::a_version_help_and_doctor` ([section 8](#8-live-suites-against-the-install)).

## 4. CLI commands

All 23 visible commands from `scripts/docs/cli-surface.json`. `nanosb --help`
lists every one of them and every global flag (check `help-lists-all`: PASS).
Image `alpine:latest` unless noted.

| Command | Exact command | Expected | Actual (excerpt) | Result |
|---|---|---|---|---|
| `--version` | `nanosb --version` | version | `nanosb 0.3.0` | PASS |
| `pull` | `nanosb pull alpine:latest` | pulled | `✓ Pulled docker.io/library/alpine:latest (1 layers, 3.7 MB)` | PASS |
| `pull` (bad ref) | `nanosb pull docker.io/library/does-not-exist-nanosb:0` | exit 1 | `Error: Failed to pull image: ... Not authorized` (exit 1) | PASS |
| `images` | `nanosb images`; `nanosb --format json images` | lists alpine | `library/alpine │ latest │ 3.7 MB` | PASS |
| `run` | `nanosb run -f --name v-fg alpine:latest echo hello-from-windows` | output, exit 0 | `hello-from-windows` (exit 0) | PASS |
| `run` (exit code) | `nanosb run --name v-exit7 alpine:latest sh -c "exit 7"` | CLI exit 7, recorded | exit 7; `ps -a`: `Stopped (7)` | PASS |
| `run` (JSON) | `nanosb --format json run --name v-json alpine:latest sh -c "echo json-out; exit 3"` | JSON, exit 3 | `"exit_code": 3, "output": "json-out\n", "sandbox": "v-json"` | PASS |
| `run` resources | `nanosb run -f --name v-res --cpus 3 --memory 1536 --disk 3000 --max-pids 64 --timeout 120 alpine:latest sh -c "..."` | reach the guest | `nproc=3 mem=1489 disk=2953 pids=64` | PASS |
| `run` user | `nanosb run -f --name v-user --user 1234:1234 --home /home/u1 --workdir /tmp alpine:latest sh -c "..."` | id/home/cwd | `id=1234:1234 home=/home/u1 pwd=/tmp` | PASS |
| `run --run-as-root` | `nanosb run -f --name v-root --run-as-root alpine:latest id -u` | `0` | `0` | PASS |
| `run` env | `nanosb run -f --name v-env -e X=y --env Z=last --env-file "...\my vars.env" alpine:latest sh -c "..."` | all four | `X=y Z=last A=1 B=two words` | PASS |
| `run` env file missing | `nanosb run --name v-envx --env-file "C:\no\such file.env" alpine:latest true` | exit 1 | `Error: failed to access env file 'C:\no\such file.env'` (exit 1) | PASS |
| `run -d` | `nanosb run -d --exec --name v-life --cpus 2 --memory 1024 alpine:latest sh -c "<tick loop>"` | prints name | `v-life` | PASS |
| `ps` | `nanosb ps`; `nanosb --format json ps`; `nanosb ps -a` | lists | `v-life ... Running`; stopped ones as `Stopped (0)`, `Stopped (7)` | PASS |
| `describe` | `nanosb describe v-life` | state, resources, mounts, log path | `State: Running`, `CPUs: 2`, `Memory: 1024 MB`, `Logs: C:\nsb-verify-20261213\home\sandboxes\v-life\logs\console.log` | PASS |
| `describe` (unknown) | `nanosb describe no-such-sandbox-x` | exit 1 | `Error: sandbox not found: no-such-sandbox-x` | PASS |
| `logs` | `nanosb logs v-life`; `nanosb logs v-life --tail 6`; `nanosb logs -f v-life` | console; last 6 bytes; follows | `tick0 ... tick4`; `tick4` (6 bytes); `-f` streamed 11 tick lines until stopped | PASS |
| `exec` | `nanosb exec v-life -- sh -c "echo out; echo err 1>&2; exit 5"` | streams, exit 5 | `out` / `err` (exit 5) | PASS |
| `exec --shell` | `nanosb exec --shell v-life -- echo $((6*7))` | `42` | `42` | PASS |
| `exec -f` | `nanosb exec -f v-life -- sh -c "echo s1; sleep 1; echo s2"` | streamed | `s1`, `s2` | PASS |
| `exec -t` | `nanosb exec -t v-life -- sh -c "tty; read x; echo got-$x"` (stdin `abc`) | PTY, input | `/dev/pts/0`, `got-abc` | PASS |
| `pause` | `nanosb pause v-life` | guest frozen | `✓ Paused v-life`; console ticks 12 -> 12 over 4 s | PASS |
| `resume` | `nanosb resume v-life`; `nanosb exec v-life -- echo after-resume` | runs again | `✓ Resumed v-life`; `after-resume` | PASS |
| `rm` (running) | `nanosb rm v-life` | refused | `Error: Sandbox v-life is running. Use -f to force removal.` (exit 1) | PASS |
| `stop` | `nanosb stop v-life` | stopped, code 0 | `✓ Stopped v-life`; `ps`: `Stopped`, `exit_code: 0`; `exec` then fails `is not running` | PASS |
| `restart` | `nanosb restart v-life` | running again | `✓ Restarted v-life`; `describe`: `State: Running` | PASS |
| `rm -f` | `nanosb rm -f v-life` | gone | `✓ Removed v-life`; not in `ps -a` | PASS |
| `delete` (alias) | `nanosb delete -f v-del` | gone | `✓ Removed v-del`; not in `ps -a` | PASS |
| `attach` | `nanosb attach v-att` (stdin `hello`, `bye`) | console in/out | `attach-ready`, `got:hello`, `got:bye`, `[console exited with code 4]`; `ps`: exit code 4 | PASS |
| `attach` (stopped) | `nanosb attach v-att` | exit 1 | `Error: sandbox 'v-att' is not running` | PASS |
| `apply` | `nanosb apply -f "...\apply proj"` (and `--dry-run`, unchanged, `--force --sandbox v-apa`, `--prune`, missing file) | create / recreate / prune | `created v-apb`, `created v-apa`; `unchanged`; `"action": "recreated"`; `"action": "deleted", "name": "v-apb"`; `Error: manifest not found` | PASS |
| `supervise` | `nanosb supervise --name v-sup --spec C:\nsb-verify-20261213\work\spec.json` | prints pid, runs | `2180`; `logs` shows `supervised-up` | PASS |
| `supervise --foreground` | `nanosb supervise --foreground --name v-supf --spec ...\spec.json` | prints pid, stays | `1228`, kept running until stopped | PASS |
| `capacity` | `nanosb capacity`; `nanosb --format json capacity` | host, budget, usage | `CPUs: 4`, `Memory: 16G`, `Max VMs: 8`, `v-sup 2 1024 MiB Running` | PASS |
| `projects` | `nanosb projects` | list | `No projects registered. Launch nanosb with --project to register one.` (registered case: TUI suite) | PASS |
| `projects-forget` | `nanosb projects-forget C:\nsb-verify-20261213\work\not-registered` | not found, exit 0 | `Project '...' was not in the registry.` (removal case: TUI suite) | PASS |
| `sessions` | `nanosb sessions --project ...\proj-a` | list | `No saved sessions for ...` (saved-session case: TUI suite) | PASS |
| `cleanup` | `nanosb cleanup --project ...\proj-a --dry-run`; `nanosb cleanup --project ...\proj-a` | list/clean | `No nanosb clones found for ...` (clones case: TUI suite) | PASS |
| `gc` | `nanosb gc --dry-run`; `nanosb gc` | dry-run keeps, gc removes dead dirs | dry-run kept `sandboxes\v-gc`; `GC complete: 1 supervisor dir(s)`; dir gone | PASS |
| `cache` | `nanosb cache prune` (`--all`: CLI suite) | prunes | `Cache is clean — nothing to prune.` | PASS |
| `doctor` | [section 3](#3-install-nanosb-win-setup-nanosb-doctor) | | | PASS |

`ps` has no `Paused` status on any platform: a paused sandbox is listed as
`Running` (as on macOS); the pause is shown by the frozen console.

## 5. Global flags

| Flag | Where exercised | Evidence | Result |
|---|---|---|---|
| `--format` | transcript | `--format json` on `doctor`, `pull`, `images`, `run`, `ps`, `apply`, `capacity` | PASS |
| `-v`, `--verbose` | transcript | `nanosb -v run --name v-verbose alpine:latest true` -> stderr `sandbox 'v-verbose' finished` | PASS |
| `--config`, `--sandbox` | TUI suite | `--config/--sandbox: the named sandbox runs`; `the other config sandbox is not started` | PASS |
| `--config` started from the file's own directory | transcript `config-cwd` | first run: `Error: Sandbox name 'v-cfg' defined in both ...`; after the fix the TUI starts with `v-cfg` (ConPTY test) | **PASS after fix ([section 9](#9-found-and-fixed))** |
| `--project` | TUI suite | `--project is mounted and writable for the agent user`; `--project registers the project` | PASS |
| `--cpus`, `--memory` | TUI suite | `describe`: `CPUs: 3`, `Memory: 2048 MB`; `--cpus reaches the guest` | PASS |
| `--timeout`, `--disk`, `--max-pids` | TUI suite | `--timeout 900 / --disk 4000 / --max-pids 300 in the config`; disk and pids reach the guest | PASS |
| `--permissions` | TUI suite | `--permissions allow-all reaches the agent command` | PASS |
| `-e`, `--env`, `--env-file` | TUI suite | `-e reaches the agent`; `--env-file reaches the agent` | PASS |
| `-r`, `--resume` | TUI suite | `-r resumes the panel`; `-r: the sandbox runs again` | PASS |
| `--session` | TUI suite | `--session resumes the panel`; `-r with --session is refused` | PASS |

## 6. Helper capabilities (`nanosb-runtime.exe`) and the SDK

`nanosb-runtime.exe serve --socket <dir>\helper.sock` from the install, hello
from the Python SDK (`hello.py`):

```
{"type": "hello_ok", "protocol": "1.1.0", "helper_version": "0.3.0", "capabilities": ["lifecycle", "exec", "fs", "logs", "metrics", "networking", "handles", "ephemeral", "secrets", "volumes", "snapshots", "pause", "restart", "wait", "docker", "docker_bridge"]}
capabilities: 16 ... missing: []
```

Each capability exercised against real microVMs through the installed helper:

| Capability | Exercised by | Result |
|---|---|---|
| `lifecycle` | conformance `lifecycle_create_get`, `lifecycle_create_rich_spec`, `lifecycle_full_flow`, `lifecycle_list`, `lifecycle_modify`, `lifecycle_start_stop`, `lifecycle_kill_remove`, `lifecycle_drain_touch`, `kill_signal`; Python quickstart | PASS |
| `exec` | conformance `exec_basic`, `exec_env_cwd`, `exec_stream_basic`, `exec_stream_error`, `exec_tty_stdin`, `shell_basic`, `attach_interactive` | PASS |
| `fs` | conformance `fs_write_read`, `fs_write_stream`, `fs_read_to_string`, `fs_list_stat_exists`, `fs_mkdir_remove_dir`, `fs_copy_rename`, `fs_host_transfer` | PASS |
| `logs` | conformance `logs_tail_cursor`, `logs_source`, `logs_follow` | PASS |
| `metrics` | conformance `metrics_snapshot`, `metrics_stream` | PASS |
| `networking` | network suite `publish_tcp_udp_dns_and_loopback_forward`, `dns_servers_override_the_gateway` | PASS |
| `handles` | `caps-handles-ephemeral.py`: labels returned by `get`, label selectors `team=verify` (both) / `idx=1` (one) / `team=nobody` (none), paginated `list` (`limit=1`, `next_cursor`, page 2 returns the other); conformance `lifecycle_create_rich_spec`, `lifecycle_modify` (labels) | PASS |
| `ephemeral` | `caps-handles-ephemeral.py`: `ephemeral: true` returned by `get`; after `stop` the sandbox is gone (`get` -> `not_found`) while the non-ephemeral one stays `stopped` | PASS |
| `secrets` | conformance `secrets_crud` (values never returned) | PASS |
| `volumes` | conformance `volumes_crud`, `volumes_mount_add`; mounts suite | PASS |
| `snapshots` | conformance `snapshots_crud`; disk suite `disk_quota_and_snapshots_of_the_writable_disk` | PASS |
| `pause` | conformance `lifecycle_pause_resume` | PASS |
| `restart` | conformance `lifecycle_restart` | PASS |
| `wait` | conformance `wait_terminal`, `timeout_step` | PASS |
| `docker` | Python `docker-connect` example (`docker run hello-world`); CLI Tier 1 ([section 7](#7-workspaces-mounts-networking-docker)) | PASS |
| `docker_bridge` | CLI bridge sandbox ([section 7](#7-workspaces-mounts-networking-docker)) | PASS |

`caps-handles-ephemeral.py` was added after the first pass; it ran (together
with a second hello and the SDK examples, all PASS again) on a second install
of the same zip into the same home, made after the uninstall checks and
removed again with `uninstall.ps1` afterwards (8/8 PASS):

```
PS> python caps-handles-ephemeral.py
  PASS labels returned by get  [{'idx': '0', 'team': 'verify'}]
  PASS ephemeral flag returned by get  [True]
  PASS label selector team=verify lists both  [['v-h0-852', 'v-h1-852']]
  PASS label selector idx=1 lists one  [['v-h1-852']]
  PASS label selector team=nobody lists none
  PASS page 1 of 2 has one entry and a cursor  [... 'next_cursor': 'v-h0-852']
  PASS page 2 returns the other sandbox  [... 'v-h1-852' ...]
  PASS ephemeral sandbox removed after stop
  PASS non-ephemeral sandbox kept (stopped)  [stopped]
```

The conformance suite ran all 40 protocol scenarios: `SCENARIOS 40 passed, 0
failed of 40`.

**SDK example.** The Python SDK examples of the VM's SDK kit (sources at
`3ea336f`) against this install, `NANOSB_HOME=C:\nsb-verify-20261213\home`
([`helper-checks.ps1`](../scripts/release/windows/live-verification/helper-checks.ps1)):

| Example | Result |
|---|---|
| `quickstart-connect` (a running `nanosb-runtime.exe serve`): create, exec, fs write/read, logs, stop, remove | PASS (3 s) |
| `quickstart-managed` (`ManagedRuntime` starts `<home>\bin\nanosb-runtime.exe` itself) | PASS (3 s) |
| `docker-connect` (claude-docker image, `docker run hello-world`) | PASS (10 s) |

```
mode: managed C:\Users\NANOSB~1\AppData\Local\Temp\nanosb-e2e-8uamsyku\helper.sock
protocol: 1.1.0
created example-python-3104 (running)
exec exit=0
  | hello from python SDK
  | Linux x86_64
fs read: written by the python SDK
stopped
removed
OK
```

## 7. Workspaces, mounts, networking, Docker

| Area | How | Evidence | Result |
|---|---|---|---|
| Workspace `isolated` | workspace suite | `isolated_workspace_lives_on_the_guest_disk_and_auto_syncs`, `isolated_workspace_without_auto_sync_leaves_the_project_alone`, `a_non_git_project_is_snapshotted_into_the_guest` (removed 2026-12-26: such a folder is shared now) | PASS |
| Workspace `shared` | workspace suite | `shared_workspace_is_a_virtiofs_share_with_documented_limits` (probe: `modes: 755 symlinks: symlink-ok`) | PASS |
| Bind mount (rw) | `apply` with `mounts: - host: '.../host share'` | guest reads `from-host`; guest write `guest-wrote` lands in `host share\out.txt` on NTFS | PASS |
| Bind mount (ro) | `apply` with `readonly: true` | `sh: can't create /ro/new.txt: Read-only file system`; nothing on the host | PASS |
| Mounts (file, tmpfs, volumes) | mounts suite | `bind_ro_file_and_tmpfs_mounts`, `dir_and_disk_image_volumes_persist_across_sandboxes`, `qcow2_and_vmdk_disk_image_volumes`, `junction_inside_a_share` | PASS |
| Publish TCP (CLI) | `nanosb run -d --exec --name v-port -p 18087:8080 alpine:latest sh -c "<nc loop>"`; `Invoke-WebRequest http://127.0.0.1:18087/` | `hello-port` | PASS |
| Publish TCP + UDP, loopback forward | network suite `publish_tcp_udp_dns_and_loopback_forward` | ok | PASS |
| DNS + outbound | `nanosb exec v-port -- sh -c "nslookup example.com; wget -qO- https://example.com"` | `Server: 192.168.127.1` ... `Address: 104.20.23.154`; `<title>Example Domain</title>` | PASS |
| DNS zones / servers | network suite `dns_servers_override_the_gateway` (+ zones in the publish test) | ok | PASS |
| Docker Tier 1 | `apply` with `docker: enabled: true`, image `ghcr.io/nanosandboxai/nanosandbox/claude-docker:5f7d67a` | `describe`: `docker: ready`; `29.10.1`; `from-docker-host-net`; `Hello from Docker!`; no default bridge in Tier 1 (`network bridge not found`, as documented) | PASS |
| Docker bridge | `apply` with `docker: enabled: true, network: bridge` | `bridge`; container `inet 172.17.0.2/16` reaches `Example Domain`; `docker run -p 9090:80` answers `from-bridge-publish` | PASS |
| Docker stop | `nanosb stop v-dkr` | `Stopped`, exit code 0 | PASS |

Bridge sandbox, exact command and output:

```
PS> nanosb exec v-dkb -- sh -c "docker network inspect bridge --format {{.Driver}} && docker run --rm alpine:3.19 sh -c \"ip -4 addr show eth0; wget -qO- http://example.com\" | grep -E \"inet |Example Domain\""
  bridge
      inet 172.17.0.2/16 brd 172.17.255.255 scope global eth0
  <!doctype html><html lang=en><head>...<title>Example Domain</title>...
  (exit 0)
```

## 8. Live suites against the install

Each suite built from `c13f800`, run as the normal user with
`NANOSB_BIN` / `NANOSB_RUNTIME_BIN` pointing at the install:

| Suite | Result |
|---|---|
| `windows_cli_live` | `13 passed; 0 failed` (122 s) |
| `windows_tui_live` | `84 passed, 0 failed` checks in 1 test (76 s) |
| `windows_conformance_live` | `SCENARIOS 40 passed, 0 failed of 40` (64 s) |
| `windows_network_live` | `2 passed; 0 failed` |
| `windows_mounts_live` | `4 passed; 0 failed` (with `--skip exec_agent_unit_tests_in_a_microvm`, see below) |
| `windows_disk_live` | `1 passed; 0 failed` |
| `windows_workspace_live` | `4 passed; 0 failed` |

`exec_agent_unit_tests_in_a_microvm` runs the exec agent's own unit-test
binary (`NANOSB_AGENT_TEST_BIN`, a development build from
`guest/crates/exec-agent`) in a microVM. It tests source code, not a release
artifact, and needs a file the release does not contain, so it is not part of
this matrix (without the variable it stops at `NANOSB_AGENT_TEST_BIN: the exec
agent's x86_64 musl test binary`).

### The TUI

`windows_tui_live` drives the installed `nanosb.exe` through a real
pseudoconsole (ConPTY, what Windows Terminal hosts): rendering and the
alternate screen, the sidebar, the agent's PTY, Tab / arrows / Enter / Esc /
Ctrl+F / Ctrl+G, bracketed paste (single and multi-line), resize reaching the
agent's PTY, every slash command (`/help`, `/exec`, `/logs`, `/mounts`,
`/disk`, `/status`, `/diff`, `/branches`, `/sync --dry-run`, `/env`, `/theme`,
`/agent`, `/skills`, `/mcp list`, `/projects`, `/project`, `/gc --dry-run`,
`/sb`, `/zoom`, `/focus`, `/copy`, `/clearhistory`, `/reconnect`, `/pause`,
`/resume`, `/close`, `/open`, `/stop`, `/restart`, `/discard`, `/apply`,
`/add`, `/kill`, `/quit`, `/destroy`), the global flags of
[section 5](#5-global-flags), and `sessions`, `projects`, `projects-forget`,
`cleanup` on what the TUI leaves behind. 84 of 84 checks PASS.

Screen captured through the same ConPTY harness
(`crates/client/tests/windows_tui_screen.rs`, 120x36, the installed
`nanosb.exe --config <cfg>\sandbox.yml` with one Claude sandbox), after the
agent panel rendered; the TUI then exited 0 on `/destroy`:

```
  ○ scr-1472
┌──────────────────────────────────────────────────────────────────────────────────┐┌ Sandboxes ───────────────────────┐
│                                             ░▓▓███▓▓░                            ││ host 4cpu · 16G ram · 134G free  │
│ *                                 ░░░░                                           ││ req 4.0G                         │
│                                 ░░░░░░░░                                         ││ [0] ● scr-1472 scr-1472 [clone] *│
│                               ░░░░░░░░░░░░░░░░                                   ││  cpu 0% mem 252M/4.0G disk 16G   │
│       █████████                                        *                         ││                                  │
│      ██▄█████▄██                        *                                        ││/sb to toggle                     │
│       █████████      *                                                           ││                                  │
│.......█ █   █ █..........................................                        ││                                  │
│                                                                                  ││                                  │
│ Let's get started.                                                               ││                                  │
│                                                                                  ││                                  │
│ Choose the text style that looks best with your terminal                         ││                                  │
│ To change this later, run /theme                                                 ││                                  │
│                                                                                  ││                                  │
│ ❯ ✔ Auto (match terminal)                                                        ││                                  │
│     Dark mode                                                                    ││                                  │
│     Light mode                                                                   ││                                  │
│     Dark mode (colorblind-friendly)                                              ││                                  │
│     Light mode (colorblind-friendly)                                             ││                                  │
│     Dark mode (ANSI colors only)                                                 ││                                  │
│     Light mode (ANSI colors only)                                                ││                                  │
│                                                                                  ││                                  │
│ ╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌ ││                                  │
│  1  function greet() {                                                           ││                                  │
│  2 -  console.log("Hello, World!");                                              ││                                  │
│  2 +  console.log("Hello, Claude!");                                             ││                                  │
│  3  }                                                                            ││                                  │
│ ╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌ ││                                  │
│  Syntax theme: Monokai Extended (ctrl+t to disable)                              ││                                  │
│                                                                                  ││                                  │
└──────────────────────────────────────────────────────────────────────────────────┘└──────────────────────────────────┘
>
 ^G global bar  Tab next tab  Terminal  ^F maximize
```

## 9. Found and fixed

### `--config <file>` started from the directory that holds the file

```
PS> cd C:\nsb-verify-20261213\work\cfg-cwd      # holds sandbox.yml
PS> nanosb --config sandbox.yml
  Error: Sandbox name 'v-cfg' defined in both C:\nsb-verify-20261213\work\cfg-cwd\sandbox.yml and sandbox.yml
  (exit 1)
PS> nanosb --config C:\nsb-verify-20261213\work\cfg-cwd\sandbox.yml
  Error: Sandbox name 'v-cfg' defined in both C:\nsb-verify-20261213\work\cfg-cwd\sandbox.yml and C:\nsb-verify-20261213\work\cfg-cwd\sandbox.yml
  (exit 1)
```

Expected: the TUI starts with `v-cfg` (the file is loaded once). Root cause:
`src/main.rs` (TUI start, "Auto-detect sandbox.yml in CWD") adds the current
directory when `!config_paths.contains(&cwd)`; the comparison is between the
directory and the given file path, so a `--config` naming the `sandbox.yml`
inside the current directory is loaded twice and `load_sandbox_files` rejects
the duplicate name. The code is not Windows-specific. `--config` from any other directory
passed (TUI suite).

**Fixed** in `fix(cli): --config naming the sandbox.yml in the current
directory loads it once`: the auto-detection now compares the resolved,
canonical files (`sandbox::sandbox_file_listed`, unit-tested), for the CWD and
for `--project`. Re-verified on the VM as the normal user with
`windows_tui_screen::config_file_named_from_its_own_directory_loads_once`,
which starts `nanosb --config sandbox.yml` and `nanosb --config <absolute
path>` from the file's own directory in a ConPTY: both render the sandbox in
the TUI and exit 0 after `/destroy` (`1 passed`). Status: **PASS**.

## 10. Uninstall

| Check | Command | Expected | Actual | Result |
|---|---|---|---|---|
| uninstall (`-NoPath` install) | `powershell -ExecutionPolicy Bypass -File uninstall.ps1` | files gone, data kept, PATH unchanged | `removed 9 files from C:\nsb-verify-20261213\home\bin`; home keeps `blobs, bundles, ext4, ... sandboxes, snapshots, volumes`; PATH unchanged | PASS |
| default install edits the user PATH | `install.ps1 -Source .\nanosb-windows-amd64.zip` into `C:\nsb-verify-20261213\home2` | PATH entry added | `added C:\nsb-verify-20261213\home2\bin to the user PATH` | PASS |
| a new terminal finds nanosb | new `powershell` with Machine + User `PATH` | `nanosb` from the install | `C:\nsb-verify-20261213\home2\bin\nanosb.exe`, `nanosb 0.3.0` | PASS |
| uninstall `-RemoveData` | `uninstall.ps1 -RemoveData` | home removed, PATH restored | `removed ...\home2\bin from the user PATH`, `removed C:\nsb-verify-20261213\home2`; user PATH byte for byte equal to before | PASS |

## 11. Summary

| Evidence | PASS | FAIL |
|---|---|---|
| Transcript: install | 7 | 0 |
| Transcript: CLI | 91 | 0 |
| Transcript: Docker | 15 | 0 |
| Transcript: uninstall | 8 | 0 |
| Transcript: `--config` from the file's directory | 0 | 2 (one bug, fixed, [section 9](#9-found-and-fixed)) |
| `--config` from the file's directory after the fix (ConPTY, both forms) | 1 | 0 |
| Helper hello (16 capabilities) | 1 | 0 |
| `caps-handles-ephemeral.py` | 9 | 0 |
| Python SDK examples | 3 | 0 |
| `windows_cli_live` | 13 | 0 |
| `windows_tui_live` (checks) | 84 | 0 |
| TUI screen capture | 1 | 0 |
| `windows_conformance_live` (scenarios) | 40 | 0 |
| `windows_network_live` | 2 | 0 |
| `windows_mounts_live` | 4 | 0 |
| `windows_disk_live` | 1 | 0 |
| `windows_workspace_live` | 4 | 0 |

**BLOCKED on credentials:** signing in to Claude inside an agent sandbox needs
a Claude account. The TUI runs reach Claude's first-run screens (theme picker,
driven by keys) and stop there; nothing past sign-in was exercised.

Every item passes; the only failure found was fixed and re-verified (section 9).

## Re-running

On the Windows machine, as the normal user, with the release assets in
`<root>\dl` and the scripts in
[`scripts/release/windows/live-verification/`](../scripts/release/windows/live-verification/):

```powershell
$env:NSB_VERIFY_ROOT = 'C:\nsb-verify'     # default C:\nsb-verify-20261213
foreach ($p in 'install', 'cli', 'docker', 'config-cwd') {
  powershell -NoProfile -ExecutionPolicy Bypass -File verify.ps1 -Part $p
}
powershell -NoProfile -ExecutionPolicy Bypass -File helper-checks.ps1
# Suites: cargo test -p nanosb-client --test <suite> --no-run, then
powershell -NoProfile -ExecutionPolicy Bypass -File suites.ps1 -Suites windows_cli_live
powershell -NoProfile -ExecutionPolicy Bypass -File verify.ps1 -Part uninstall
```

Each part writes `<root>\transcript-<part>.txt` (commands, output excerpts,
one `RESULT [id] PASS|FAIL` line per check) and `<root>\summary-<part>.txt`.
From the Mac, the project's VM is driven with `scripts/vm/vm-exec.sh --as user`
in the nanosanbox-win repository.
