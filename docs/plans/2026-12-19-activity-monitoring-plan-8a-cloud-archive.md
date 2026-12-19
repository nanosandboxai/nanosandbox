# Cloud Storage Archive Implementation Plan (8a)

**Goal:** archive the redacted activity log to AWS S3, Google Cloud Storage or
Azure Blob Storage, in a form that can be verified and queried.

**Spec:** [design §10A](2026-12-13-microvm-activity-monitoring-design.md),
mainly §10A.1–3 and §10A.7–10. **Issue:** #383 (part).

**Architecture:** a new crate `crates/monitor-export` reads
`<sandbox>/activity/` and uploads through the `object_store` crate. It is
linked into `nanosb` behind the feature `monitor-export` (on by default) and
not into the slim `nanosb-runtime` helper.

## Constraints

- Reads only `activity*.jsonl` (and `pty-*.log` when `include_pty`); never
  writes inside a sandbox directory.
- A failing sink never blocks capture, and one sandbox's failure never stops
  another's upload.
- Destinations come from `~/.nanosandbox/monitor/export.yml` or
  `NANOSB_MONITOR_EXPORT` only. No credential in the file or in any error.
- `export.yml` must be owned by the user and not writable by others.
- Plain http only to loopback, or with `insecure: true`.
- Rust 1.94 (the CI toolchain): `object_store` stays on 0.14.2.

## Tasks

| # | Deliverable | Proof |
|---|---|---|
| 1 | `config.rs`: parse and validate `export.yml` | unknown fields, credentials in URLs, unsafe http and loose permissions are rejected |
| 2 | `ocsf.rs`: `to_ocsf(&StoredEvent, &Context) -> Value` | every kind in `kind::ALL` meets the pinned schema's required attributes and constraints |
| 3 | `segment.rs`: closed segment to native, OCSF and manifest objects | native bytes identical; deterministic keys; damaged segment marked |
| 4 | `cursor.rs`, `archive.rs`: upload pass with per-sandbox cursor | no re-upload, resume after failure, manifest last, gap detection, re-created sandbox |
| 5 | `verify.rs`: check an archive from the store alone | detects edited, missing and reordered segments; accepts overlaps |
| 6 | `store.rs`: S3, Google and Azure backends | builder tests, plus live tests against emulators (`--ignored`) |
| 7 | CLI `nanosb monitor serve / upload / status / verify-archive`; docs | CLI tests; README, AGENTS.md, CI |

## Review focus

1. The active file grows after an `--include-active` upload.
2. Retention deletes a segment before it was uploaded, or during the pass.
3. The same sandbox name is re-created with sequence numbers starting at 1.
4. The destination changes: everything still on disk goes to the new one.
5. Sandbox names containing `/`, `=` or `..` must not escape their key prefix.

## Not in this plan

- Automatic upload on sandbox removal and the `export.dropped` event: both
  need the supervisor to own a writer (plan 2). Until then the exporter reports
  gaps in `monitor status` and in the manifest.
- Prometheus, OTLP and OCSF file sinks (plan 8b).
