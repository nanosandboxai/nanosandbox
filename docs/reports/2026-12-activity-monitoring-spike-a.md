# Spike A — network capture source (2026-12-19)

**Result: gvproxy's `-pcap` fails the hard gate. Network capture moves to a
frame tap in our libkrun fork**, the fallback approved in design §6.4.

Host: macOS arm64. gvproxy built from the pinned submodule (`aca08de8`). A test
client played the guest on gvproxy's socket; no VM was booted.

| # | Question | Answer |
|---|---|---|
| 1 | Does gvproxy write to a named pipe? | **No.** It deletes the path and creates a regular file (`pkg/virtualnetwork/virtualnetwork.go:62`). The capture then grows on disk with full packet contents, which the design forbids. |
| 2 | Does a slow reader stall the guest? | **Yes.** Given an inherited pipe (a workaround), networking stopped after 2 of 500 packets and did not recover. The write is synchronous on the forwarding path. In the source, a write error panics the process. |
| – | Side effect | With `-pcap`, gvproxy also logs every packet to stderr. |
| 3 | Can flows be parsed? | Not tested on real traffic. Moves to the tap. |
| 4 | Confinement change for gvproxy? | Not needed; gvproxy is unchanged. |
| 5 | Cost at 1 Gbit/s | gvproxy not measured, as it fails gate 2. The tap is below. |
| 6, 7 | Outbound access through TSI | **Open.** Needs a VM. |

## Cost of the tap (micro-benchmark)

85,000 frames/s of 1,514 bytes, about 1 Gbit/s. The VMM side copies 96 bytes of
bulk frames, and whole frames for DNS and the start of TLS or HTTP. It sends
them on a non-blocking datagram socket; the reader counts bytes per flow.

| Frames per datagram | VMM thread | Reader |
|---|---|---|
| 1 | 6.8 % of a core | 13.9 % |
| 4 | 1.9 % | 4.2 % |
| 16 | 1.0 % | 1.6 % |

With a stalled reader the tap drops records and counts them; a frame costs at
most 365 ns and forwarding never waits.

**Consequence:** the 5 % budget holds only with batching. The tap must collect
records and send when the buffer is full or 5 ms after the first record, not
once per frame. To be confirmed in a real VM.

## Fork check

The fork's `nanosandbox` branch is at `9fbc8426`, which `main` already pins.
No existing commit provides a network tap.
