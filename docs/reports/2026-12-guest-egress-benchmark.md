# Guest egress benchmark (epic #288, TTY-11 #299)

Status: **method and harness ready; measurements pending.** The harness needs a
running sandbox, and `libkrun.a` is not built on the authoring host. No
product code depends on this spike.

## Question

Is guest network egress a meaningful part of perceived agent latency (agent
CLIs make many HTTPS calls to model APIs)? And which backend should be the
default: gvproxy, TSI or passt?

## Harness

`scripts/bench/net/` runs inside a sandbox through `nanosb exec` and prints one
Markdown row:

```bash
# Sandbox image needs curl + getent; iperf3 for the throughput column.
scripts/bench/net/run.sh <sandbox> gvproxy
SKIP_IPERF=1 scripts/bench/net/run.sh <sandbox> tsi
```

| Script | Measures |
|---|---|
| `https.sh [url] [n]` | `curl -w` connect, TLS-done and total time to a 204 endpoint, p50/p95 over n requests |
| `dns.sh [n]` | resolver round-trips (`getent hosts`), p50/p95 |
| `iperf.sh [secs]` | guest → host and host → guest TCP throughput against a one-shot host `iperf3 -s` (`HOST_ADDR`, default gvproxy's host alias `192.168.127.254`) |

## Selecting a backend

| Backend | How to select it today | Isolation |
|---|---|---|
| gvproxy (virtio-net, default) | default when `gvproxy` is found (`PATH`, `$NANOSB_HOME/bin`, `~/.nanosandbox/bin`) | the guest has its own network stack; egress goes through gvproxy's user-space stack on the host |
| TSI (transparent socket impersonation) | make gvproxy unfindable for the run, e.g. temporarily move it out of those three paths (the runtime logs `using TSI networking`) | guest sockets become **host sockets in the host network namespace**: the guest reaches host-local services, and port conflicts between sandboxes are possible (`runtime/crates/runtime/src/runtime/libkrun.rs`, see the comment by the gvproxy fallback) |
| passt (Linux) | not wired: the pinned libkrun fork (`LIBKRUN_SHA` a35080e9) exposes `krun_add_net_unixgram` (used for gvproxy) but nanosb has no passt launcher. Adding one is a runtime change (fork check per AGENTS.md) | user-space like gvproxy, Linux only |

## Results

| backend | HTTPS connect p50/p95 ms | TLS done p50/p95 ms | total p50/p95 ms | DNS p50/p95 ms | iperf3 up / down Mbit/s |
|---|---|---|---|---|---|
| gvproxy (macOS) | pending | pending | pending | pending | pending |
| TSI (macOS) | pending | pending | pending | pending | n/a |
| gvproxy (Linux/KVM) | pending | pending | pending | pending | pending |

Fill each row with `scripts/bench/net/run.sh` on a host with a built
`libkrun.a`. Also record the host (`uname -a`, CPU) and `nanosb --version`.

## Preliminary recommendation (to confirm with data)

- **Keep gvproxy as the default.** TSI's speed advantage, if any, comes with the
  guest sharing the host's network namespace, which contradicts the sandbox's
  isolation goal. TSI should stay a degraded fallback that is never used
  silently. Today the runtime already logs it and refuses it when gvproxy
  failed to start.
- **Expected outcome.** Per-request overhead in the low milliseconds, against
  model-API round-trips of hundreds of milliseconds. That would make egress a
  secondary factor next to the terminal fixes in TTY-2/3/4 (keystroke → guest
  p95 went from 69 ms to 0.17 ms).
- **passt.** Revisit only if Linux numbers show gvproxy throughput limiting real
  workloads (large `git clone`/package installs).
