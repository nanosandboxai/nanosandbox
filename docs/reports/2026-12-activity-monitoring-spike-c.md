# Spike C — guest identity in virtiofs requests (aarch64, Apple Silicon; the same check passes on Linux/KVM x86_64 in CI)

| # | Question | Answer |
|---|---|---|
| 1 | Is the FUSE header id the guest pid (root pid namespace)? | The shell that created `/agent/fse/a.txt` reported pid `222`; the record's `tid` is `222` — equal (single-threaded process: tid = pid). It is the calling thread id in the guest's root pid namespace (FUSE uses the mounter's namespace). Inside an in-guest Docker container the same root-namespace id is reported, not the container-local pid. |
| 2 | Can the guest-relative path be rebuilt at each op, at what cost? | Yes: 3013 file events, 0 with an unknown path. The VMM keeps a `(parent, name)` map from lookup, readdirplus and create-type replies (O(1) per op, capped at 1M inodes). |
| 3 | Ops/s and record volume | 3000 creates in 7548 ms (397 creates/s as recorded); 3000 create records, 0 dropped and counted. One datagram per record (≤ 8.3 KiB), so records cannot tear. |
| 4 | Header id is the thread id, 0 for writeback | 3 records with `tid` 0 (kernel writeback/release). Records carry `tid`; mapping to a process uses the kernel sensor. |
