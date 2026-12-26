<!-- target: content/docs/architecture/images.md -->
# Image cache (`images` capability)

The runtime helper (`nanosb-runtime`) manages the shared OCI image cache in
`~/.nanosandbox` and exposes it over the protocol when it advertises the
**`images`** capability. The desktop app's Images view is built on it; any
client can use it.

| Verb | Request | Response |
|---|---|---|
| `image_list` | — | `{ images: [ImageInfo] }` |
| `image_pull` | `{ reference }` | ack, then `image_pull` progress events until `done` |
| `image_remove` | `{ reference, force }` | ok |
| `image_prune` | — | `{ removed: [reference], freed_bytes }` |

`ImageInfo` is `{ reference, digest, size_bytes, pulled_at_ms, used_by,
used_by_unknown? }`; `used_by` names the sandboxes (running or stopped) whose
config uses the image, and `used_by_unknown: true` says it may be incomplete (a
sandbox directory has no readable `config.json` yet).
A pull progress event is `{ layer, current, total, done }` per layer.

## Rules

- **Helper only.** The capability is advertised by the runtime helper, never
  by a sandbox supervisor; supervisors answer the verbs `unsupported`.
  It is additive: the protocol version does not change, and clients ignore
  capabilities they do not know.
- **References are normalized** like sandbox configs: agent short names (such
  as `claude`) resolve to the agent image registry, other bare names to
  `docker.io/library/`.
- **Cancelling a pull** is closing the connection: the helper aborts the
  downloads and removes their temp files. An image is marked cached only after
  every blob is downloaded and verified, so a cancelled pull leaves nothing
  half-cached.
- **Removal never breaks a sandbox.** `image_remove` refuses an image any
  sandbox uses; `force` removes it anyway unless a *running* sandbox uses it,
  which is always refused. Removing deletes the cache entry plus the blobs,
  layers and golden rootfs no other cached image references. `image_prune`
  removes every unused image and reports the bytes actually freed.
- **Removal fails closed.** When the helper cannot tell which images are in
  use — the sandboxes directory is unreadable, or a sandbox directory has a
  missing or half-written `config.json` — `image_remove` and `image_prune`
  answer an error and delete nothing; `image_list` still lists, with
  `used_by_unknown: true`. A sandbox whose state
  cannot be read counts as running. They also refuse when `$NANOSB_HOME` is not
  the image cache root.
- **Cache lock.** Every pull holds `~/.nanosandbox/images.lock` shared;
  removal takes it exclusively (waiting up to 10 s for running pulls, then
  answering "the image cache is busy"), so a pull can never count a blob as
  cached that a removal then deletes.
- **Registry TLS trust.** Every pull (helper, `nanosb pull`/`run`, `nanosb
  supervise`) verifies registry certificates against the OS trust store
  (macOS keychains, the Linux CA bundle, the Windows certificate store, or the
  certificates named by `SSL_CERT_FILE` / `SSL_CERT_DIR` in its place), so
  corporate CAs work; when that set is empty
  or unreadable, the bundled Mozilla roots are used. Windows also adds the
  bundled roots to its OS set, because a fresh machine's store is not complete
  (a root an administrator removed is still trusted if the bundled set has it);
  with `SSL_CERT_FILE` or `SSL_CERT_DIR` set it adds nothing.
  On macOS, pulls no longer go through the system's
  platform verifier, so certificate revocation is not checked through the
  OS; a registry configured with `skip_tls_verify` still skips verification.

The full wire definition is in the repository's
`docs/protocol/protocol.md` (§ images).
