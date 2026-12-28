# Nanosandbox SDKs

Eight protocol clients — **Rust, Python, TypeScript/Node, Go, Ruby, Java,
C#/.NET, Kotlin** — plus one language-agnostic conformance harness.

Every SDK is a **thin client over the versioned `nanosb-protocol` (v1.0.0)**:
it speaks NDJSON on a Unix stream socket (a named pipe on Windows,
[protocol.md §2.1](../docs/protocol/protocol.md#21-windows-endpoint-named-pipe))
to the `nanosb-runtime` helper, which
owns the microVM (boot, exec, fs, logs, metrics, volumes, secrets, snapshots,
pause/resume). No SDK hosts a VM itself, and none depends on a native addon or
the retired C ABI — so all eight share one wire contract and one test corpus.
The Docker-in-VM capabilities `docker` / `docker_bridge` and the activity-monitoring
capabilities `activity_host` and `kernel_sensor` belong to the additive
revision `1.1.0`: the helper advertises them only to a client whose `hello`
offers `protocol_max` >= `1.1.0`. Every SDK offers `1.0.0`..`1.1.0` and accepts
either answer, so all of them see these capabilities when the helper has them
([protocol.md §3](../docs/protocol/protocol.md#3-handshake-hello--version--capability)).

```
   SDK client ──NDJSON / Unix socket──▶ nanosb-runtime (helper)
                                          ├─ supervisor ─▶ libkrun ─▶ microVM
                                          ├─ console / logs / metrics
                                          └─ control socket (exec / fs / attach)
```

## The SDKs

| SDK | Directory | Runtime | Entry point | Install / run |
|---|---|---|---|---|
| Rust | [`rust/`](rust/README.md) | Rust | `nanosandbox-sdk` (re-exports `nanosb-client`) | `cargo add nanosandbox-sdk` |
| Python | [`python/`](python/README.md) | Python ≥ 3.9 | `nanosandbox.SandboxClient` | `pip install nanosandbox-sdk` |
| TypeScript/Node | [`typescript/`](typescript/README.md) | Node ≥ 24 | `nanosandbox-sdk` (ESM) | `import { SandboxClient } from "nanosandbox-sdk"` |
| Go | [`go/`](go/README.md) | Go ≥ 1.27 | `github.com/nanosandboxai/nanosandbox/sdk/go/nanosandbox` | `go get github.com/nanosandboxai/nanosandbox/sdk/go` |
| Ruby | [`ruby/`](ruby/README.md) | Ruby ≥ 2.6 | `nanosandbox` | `gem install nanosandbox-sdk` |
| Java | [`java/`](java/README.md) | JDK ≥ 21 | `nanosandbox.SandboxClient` | `ai.nanosandbox:nanosandbox-sdk` (Maven Central) |
| C#/.NET | [`dotnet/`](dotnet/README.md) | .NET ≥ 8 | `SandboxClient` | `dotnet add package Nanosandbox.Sdk` |
| Kotlin | [`kotlin/`](kotlin/README.md) | JDK ≥ 21 | `nanosandbox.kt.KotlinClient` | `ai.nanosandbox:nanosandbox-sdk-kotlin` (Maven Central) |

Each README documents that SDK's install, full usage, and test commands.

## Quick start

Connect to a running helper:

```python
# Python (others are analogous — see each README)
from nanosandbox import SandboxClient
client = SandboxClient.connect("/path/to/helper.sock")
box = client.create({"image": "library/alpine:latest", "name": "demo"})
print(box.exec("echo", ["hello from a microVM"])["stdout"])
```

Or let the SDK **start the helper for you** via `ManagedRuntime` (locates/spawns
`nanosb-runtime serve` on a private socket, then tears it down):

| SDK | Launch |
|---|---|
| Rust | `let rt = ManagedRuntime::start()?; SandboxClient::connect(rt.socket())?` |
| Python | `with ManagedRuntime() as rt: SandboxClient.connect(str(rt.socket))` |
| TypeScript | `const rt = await ManagedRuntime.start(); await SandboxClient.connect(rt.socket)` |
| Go | `rt, _ := nanosandbox.StartRuntime(15*time.Second)` |
| Ruby | `Nanosandbox::ManagedRuntime.open { \|rt\| ... }` |
| Java | `try (var rt = ManagedRuntime.start()) { ... }` |
| Kotlin | `val rt = nanosandbox.ManagedRuntime.start()` |
| C#/.NET | `using (var rt = ManagedRuntime.start()) { ... }` |

Every `ManagedRuntime` — **in all eight SDKs, Rust included** — resolves the
helper via `NANOSB_RUNTIME_BIN` → `$NANOSB_HOME/bin/nanosb-runtime` → `PATH` →
the repo `target/debug/nanosb-runtime`. When the helper is missing, it
**auto-provisions** via the shared `scripts/sdk/ensure-runtime.sh` provisioner
(located via `NANOSB_PROVISIONER`, the package/repo, or an embedded copy shipped
with the SDK), downloading and verifying the per-platform runtime bundle under
`$NANOSB_HOME`, pinned to the SDK's release version — so the package-manager
install is the only step needed.

Provisioning is configured by environment variables: `NANOSB_HOME` (install
root, default `~/.nanosandbox`), `NANOSB_VERSION` (runtime version to download,
pinned to the SDK's release version), `NANOSB_RUNTIME_URL` (release base URL),
`NANOSB_RUNTIME_SHA256` (expected sha256), `NANOSB_OFFLINE=1` (never
download), and `NANOSB_PROVISIONER` (explicit provisioner path).

`NANOSB_HELPER_LOG=<file>` makes the helper that an SDK starts append its log to
that file, readable by your user alone. The file grows without a limit: set it to
look for a fault, not for good. Without it most SDKs discard the log.

The bundle is checked against the sha256 published beside it
(`<bundle>.sha256`), or against `NANOSB_RUNTIME_SHA256` when that is set.
A mismatch installs nothing, and neither does a mirror (`NANOSB_RUNTIME_URL`)
without that file: set `NANOSB_RUNTIME_SHA256` for it.
The published checksum comes from the same place as the file, so it catches a
damaged or mixed-up download, not a changed release.

**Windows 11 x64.** All eight SDKs run on Windows against the same helper
(`nanosb-runtime.exe`, WHP microVMs). An endpoint is still a path; it maps to
the named pipe `\\.\pipe\nanosb-<16 hex>`, and every SDK verifies that the
pipe's server runs as the current user before sending anything
([protocol.md §2.1](../docs/protocol/protocol.md#21-windows-endpoint-named-pipe)).
`ManagedRuntime` looks for `nanosb-runtime.exe` (`NANOSB_HOME` defaults to
`%USERPROFILE%\.nanosandbox`) and provisions with `scripts/sdk/ensure-runtime.ps1`
(Windows PowerShell, no admin rights), which installs
`nanosandbox-runtime-windows-amd64.zip`.

## Headless code agents

Use an agent image and its headless command instead of Alpine. Inject the
provider key as an environment variable, start the sandbox, and exec the
command.

| Agent | Image (under `ghcr.io/nanosandboxai/nanosandbox/`) | Headless command | Environment |
|---|---|---|---|
| Claude Code | `claude:latest` | `claude --print "<prompt>"` | `ANTHROPIC_API_KEY` |
| Codex | `codex:latest` | `codex exec --skip-git-repo-check --json "<prompt>" < /dev/null` | `CODEX_API_KEY` (and `OPENAI_API_KEY`) |
| Gemini CLI | `gemini:latest` | `gemini -p "<prompt>"` | `GEMINI_API_KEY` |
| Goose | `goose:latest` | `goose run --text "<prompt>"` | `ANTHROPIC_API_KEY` or `OPENAI_API_KEY` |
| Aider | `aider:latest` | `aider --message "<prompt>" --yes --no-auto-commits` | provider key |
| OpenCode | `opencode:latest` | `opencode run "<prompt>"` | provider key |
| Crush | `crush:latest` | `crush run "<prompt>"` | provider key |

Verified Codex example (run against `v0.3.0-rc2`; the final event carries the
agent message `ok`):

```python
import os
from nanosandbox import ManagedRuntime, SandboxBuilder, SandboxClient

with ManagedRuntime() as rt:
    client = SandboxClient.connect(str(rt.socket))
    box = client.create_with(
        SandboxBuilder("ghcr.io/nanosandboxai/nanosandbox/codex:latest")
        .with_name("codex-agent")
        .with_env("OPENAI_API_KEY", os.environ["OPENAI_API_KEY"])
        .with_env("CODEX_API_KEY", os.environ["OPENAI_API_KEY"])
        .with_resources(2, 2048)
    )
    box.start()
    out = box.exec(
        "sh",
        ["-c", "codex exec --skip-git-repo-check --json 'Reply with exactly: ok' < /dev/null"],
    )
    print(out["stdout"])
    box.remove(force=True)
```

`remove(force=True)` stops the sandbox first. Without `force` a sandbox that runs is refused
(`invalid_state`): wait until it has stopped, or try again.

Codex waits for stdin when it is not a TTY, so redirect it from `/dev/null`;
this image uses `CODEX_API_KEY` for API-key auth. For Claude, use
`claude --print "<prompt>"` with `ANTHROPIC_API_KEY`. See
<https://nanosandbox.ai/docs/sdk/agents> for the full guide and per-language
adapters.

## Not yet in the SDKs

The helper-only `images` capability (`image_list` / `image_pull` /
`image_remove` / `image_prune`, see
[`docs/protocol/protocol.md`](../docs/protocol/protocol.md)) is wrapped only by
the Rust reference client (`SandboxClient::image_*`, so also the Rust SDK). The
other language SDKs do not expose it yet; its conformance scenario lives in
`crates/conformance/scenarios/` (helper-only), outside the shared corpus.

## Which image a start uses: `pull_policy`

A field of a sandbox's spec, for every SDK:

- `always` (default): the registry is asked for a newer image when it last confirmed the
  tag more than an hour ago (`NANOSB_IMAGE_MAX_AGE_SECS` of the helper). When it does not
  answer within 5 seconds, or the newer image can't be pulled whole, the sandbox starts
  with the image that is here, and a notice says so.
- `missing`: an image that is here is used without asking, however old it is. It is pulled
  only when it is not here, or not whole.
- `never`: nothing is asked and nothing pulled. An image that is not here, or not whole, is
  refused; `nanosb pull <image>` gets it.

`nanosb pull` gets the newest image for all three.

## Fields without effect

`stat_virtualization` in a sandbox's spec is accepted and has no effect on any system
yet. Leave it out.

## Error handling

Wire errors are `{type:"error", code, message}` with stable codes:
`bad_request`, `incompatible_version`, `not_found`, `invalid_state`,
`unsupported`, `unauthorized`, `timeout`, `transport`, `io`, and `internal`.
Retry only `timeout`/`transport` for idempotent calls; treat `not_found` as a
missing sandbox; check `supports()` before optional verbs; re-raise unknown
errors. A non-zero `exec` exit code is a result, not a protocol error.

`exec`, `shell` and the file calls run in the guest as the sandbox's `user`
when the spec has one and neither a `command` nor Docker; otherwise as root.
For a sandbox with a `command` or Docker, add the optional
`"workload_user": true` to the request passed to `exec_with` / `exec_stream`
(Rust: `ExecRequest::workload_user`) to run as the `user` there as well.

`start` / `restart` of a stopped sandbox needs its environment again: the values
of `env` and `secret_env` are saved nowhere. Without them the call fails with
`invalid_state` and their names; pass them to the same call (`start(env)`; Go
`StartWithEnv`, Rust `start_with_env`, and the same for `restart`).

When sending a large input to a session fails in the middle, a part of it was
delivered: don't just send it again.

Each SDK exposes the code plus helpers (`is_not_found`/`isNotFound`, …). Full
table, accessors, and per-language handlers:
<https://nanosandbox.ai/docs/sdk/errors>.

## Conformance suite

All SDKs are validated by **one** corpus: [`conformance/`](conformance/README.md)
holds the harness contract (`SPEC.md`) and **40 scenarios** (lifecycle, exec /
exec_stream / shell / attach, fs incl. streamed write, logs, metrics, volumes,
secrets, snapshots, errors, timeouts, capability gating).

```bash
cargo build -p nanosb-conformance     # the harness
# each SDK runs the same corpus through its own driver, e.g.:
python3 sdk/python/conformance/run.py
node    sdk/typescript/conformance/run.mjs
go      run ./sdk/go/conformance/run.go
ruby    -I sdk/ruby/lib sdk/ruby/conformance/run.rb
java    -cp <build> Run
dotnet  run --project sdk/dotnet/conformance
java    -cp sdk/kotlin/nanosandbox-sdk-kotlin.jar nanosandbox.kt.RunKt
```

Expected: `42 passed, 0 failed` (the 40 scenarios,
`builders.json` and `late_error.json`).

## Real microVM end-to-end

Beyond the scripted harness, the seven other SDKs have **opt-in live tests**
(`NANOSB_E2E=1`) on real sandboxes: a smoke test, the
[live corpus](conformance/README.md#the-live-corpus) (cases as data, run through
each SDK's own methods) and the first use from an empty `NANOSB_HOME`. The Rust
client has its own (`crates/client/tests/conformance_live.rs` and others).

```bash
python3 scripts/sdk/live.py            # all seven; or name some: python go
```

What it needs: [`docs/ci.md`](../docs/ci.md#the-sdks-live-tests). See also
[`docs/live-verification.md`](../docs/live-verification.md) and
[`docs/plans/2026-10-11-sdk-live-e2e-plan.md`](../docs/plans/2026-10-11-sdk-live-e2e-plan.md).

## References

- Protocol spec: [`docs/protocol/`](../docs/protocol/)
- Conformance contract: [`conformance/SPEC.md`](conformance/SPEC.md)
- Runtime setup / packaging: [`docs/runtime-setup.md`](../docs/runtime-setup.md)
- Live verification: [`docs/live-verification.md`](../docs/live-verification.md)
- CI/CD & publishing plan: [`docs/epics/epic-4-sdk-ci-cd-and-publishing.md`](../docs/epics/epic-4-sdk-ci-cd-and-publishing.md)

## Layout

```
sdk/
├── conformance/     # harness contract (SPEC.md) + 40 shared scenarios + the live corpus
├── rust/            # Rust client (re-exports nanosb-client) + ManagedRuntime
├── python/          # Python client + ManagedRuntime
├── typescript/      # TypeScript/Node client + ManagedRuntime
├── go/              # Go client + ManagedRuntime
├── ruby/            # Ruby client + ManagedRuntime
├── java/            # Java client + ManagedRuntime
├── dotnet/          # C#/.NET client + ManagedRuntime
└── kotlin/          # Kotlin facade over the Java SDK
```