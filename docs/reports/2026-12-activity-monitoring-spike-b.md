# Spike B — Linux audit in the libkrunfw guest kernel (2026-12-21)

Run on a GitHub-hosted `ubuntu-latest` runner (x86_64, KVM) by
`.github/workflows/monitoring-linux.yml`, step "Spike B"
(`runtime/scripts/ci/monitoring/spike-b-{audit,probe}.sh`), run 50797483228.
Guest: alpine with the `audit` package, as root, booted through
`nanosb supervise --spec` on the stock libkrunfw 6.12.76 kernel.

**Verdict: audit works and its lock holds, but the overhead gate is not met on
a worst-case benchmark, and guest root can replace the audit daemon. Plan 5
can proceed only with a cheaper rule set and a lightweight relay, measured on a
real workload first.**

| # | Question | Answer |
|---|---|---|
| 1 | Builds and boots? | **x86_64: yes, no overlay needed** — the stock config already has `CONFIG_AUDIT=y`, `CONFIG_AUDITSYSCALL=y`, and no IA32 compat. **arm64: `CONFIG_AUDIT` is off and `COMPAT=y`**, so it needs an overlay; not built yet. Stock VM boot + `/bin/true`: 2.3 s end to end. |
| 2 | Overhead (budget ≤ 5 %) | **Not met on the worst case.** 3000-exec storm: +6.2 % with rules and no daemon (records not generated, see 5), **+61.6 %** with `auditd`, +34.2 % with `auditd` stopped (kernel-side record generation only). 1000-file loop in `/tmp` with the write watch: **+89.2 %**. A build workload (`cargo build`, `npm install`) was not measured; an exec storm of `/bin/true` is the extreme case. |
| 3 | Immutable mode vs guest root | **Holds.** After `auditctl -e 2`: delete rules, disable audit, add a rule and change `backlog_wait_time` are all refused; the 4 rules stay loaded. |
| 4 | New daemon after the first exits, while locked | **Yes** — `auditd` killed (pid 1742), a new one registered (pid 3889). Guest root can take over the record stream; the host must treat the relay's death as terminal (`sensor.dead`), as design §6.7 already says. |
| 5 | No daemon: records on the kernel console? | **0 lines in kmsg.** Without a daemon audit stays disabled (`enabled 0`), so nothing is generated; the console fallback needs `auditctl -e 1` without a daemon. Not tested yet. |
| 8 | `backlog_wait_time 0` with a stalled daemon | **No stall.** Setting it before the lock works; with `auditd` SIGSTOPped the storm ran +34 % (record generation), not the kernel's default 60 s waits. |
| 10 | Hardening sysctls today | `kptr_restrict 0`, `dmesg_restrict 0`, `unprivileged_bpf_disabled 0`, `perf_event_paranoid 2`, `io_uring_disabled 0`, `unprivileged_userfaultfd 0`; **`/proc/kcore` readable by guest root**, `/dev/mem` present. Inputs to plan 4. |
| 12 | Guest root hijacks the feed | See 4: replacing the daemon is possible; what the host can observe is the relay connection ending. |
| 6, 7, 9, 11 | Docker-build rule volume; config trims; io_uring off; console cross-check | **Not answered yet.** |

## What this changes

- The x86_64 kernel needs no audit overlay; arm64 (the macOS guest) does.
- The overhead must be cut before plan 5 ships: drop the `/tmp` watch and
  `exit_group` from the default rules, filter on `success`, replace `auditd`
  with the design's minimal relay (no formatting, no disk), then measure a real
  build workload against the 5 % budget.
- Plan 4 must set the sysctls above and turn off `/proc/kcore`, `/dev/mem`.
