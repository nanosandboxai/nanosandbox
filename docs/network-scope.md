# Network scope

`network.scope` limits where a sandbox's outbound traffic may go. gvproxy enforces
it on the host, on every system, so nothing inside the guest can lift it. "Local
networks" are host loopback, private (RFC 1918), shared (RFC 6598) and link-local
addresses.

| `scope` | Host loopback | Local networks | Internet | DNS through the gateway |
|---|---|---|---|---|
| `any` (default) | yes | yes | yes | all names |
| `public` | no | no | yes | all names |
| `private` | yes | yes | no | all names |
| `group` | yes | no | no | the sandbox's DNS zones only |
| `none` | no | no | no | the sandbox's DNS zones only |

The guest reaches the host's loopback at `192.168.127.254`. A destination is matched
after DNS and after gvproxy's address translation. A blocked TCP connection is reset;
a blocked UDP datagram or ping is dropped. Published ports work in every scope.

## macOS and Linux

- `public` also leaves out the host's own addresses, public ones too, and multicast,
  broadcast, reserved and benchmarking (RFC 2544) ones.
- With another scope than `any`, the gateway offers the guest only DNS and DHCP.
- In `private`, `group` and `none`, the guest's DNS server is the gateway unless
  `network.dns` names others, as public ones are out of reach.
- `network.enabled: false` with another scope than `any` is the scope `none`.
- `NANOSB_OUTBOUND_DENY` adds destinations that no sandbox may reach, whatever its
  scope: CIDR prefixes separated by commas. It belongs to the environment of the
  program that runs the VM.

With another scope than `any`, or with `NANOSB_OUTBOUND_DENY`, a sandbox starts only
when gvproxy enforces the limits. The start fails when gvproxy is missing, when it
does not know the flags, or when it is not ready within 5 seconds. There is no
fallback to TSI then.

The flags are `-outbound-allow`, `-outbound-deny`, `-outbound-deny-host`,
`-no-upstream-dns` and `-no-gateway-api`. The upstream gvproxy does not have them:
`runtime/scripts/build-gvproxy.sh` builds it with our patches, as every release does.
Check another one with `gvproxy -h`. Scope `any` works with every gvproxy.

With our build, the gateway offers a sandbox DNS and DHCP only, in every scope.

Windows: [`windows.md`](windows.md#networking).
