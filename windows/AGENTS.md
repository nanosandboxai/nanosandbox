# AGENTS.md

Instructions for AI agents working in `nanosanbox-win` — the Windows crates,
dependency builds, installer and test infrastructure for nanosandbox.

Start here: `docs/roadmap.md` (epics, repo split, parity checklist),
`docs/windows-runtime-analysis-and-design.md` (design), skills in
`.claude/skills/` (`windows-vm-testing`, `windows-porting-rules`).

## Definition of done: everything PASS, nothing partial (MANDATORY)

A check, test, device, capability, acceptance criterion or issue is either
**PASS / DONE** or it is **not finished**. There is no "partial", "mostly",
"good enough" or "known limitation" status that counts as done.

- Every item in a verification matrix, test plan, spike or issue checklist
  must reach **PASS**. "Optional" items are included: if an item is in the
  matrix, it must pass.
- If an item does not pass, it is **OPEN**. Record it as `OPEN` (never
  `PARTIAL`), with the exact failure, the root cause if known, and the fix
  you are working on or the issue that tracks it. Then keep working on it.
- Do not close an issue, mark a task done, write a verdict, or report success
  while any item under it is OPEN. A summary that contains OPEN items must
  say plainly that the work is not finished.
- Do not reach PASS by redefining the item: no narrowing the test, no
  moving the goalposts into "documented limitations", no marking it
  optional or out of scope after the fact. Changing scope requires an
  explicit decision by the user, recorded in the issue.
- If something upstream is broken (libkrun, libkrunfw, gvproxy, Windows),
  fix it: in our fork, with a patch carried in the build, or by contributing
  upstream. "Upstream bug" is a root cause, not a status.
- PASS means verified on the target: Windows results come from the Azure
  test VM as described in the `windows-vm-testing` skill, run **as the normal
  user** (`--as user`) unless the item is explicitly about another context.
  Reasoning about code is not verification.
- The only acceptable stop short of PASS is a blocker only the user can
  remove (credentials, paid resources, an access grant, a product decision).
  Report it as BLOCKED with what is needed, and continue with everything
  else.

## Working rules

- Target: Windows 11 x64; native WHP through libkrun; no admin at run time;
  protocol v1.0.0 unchanged. See `windows-porting-rules`.
- Windows verification: the Azure VM only (`scripts/vm/`). One VM command
  at a time; deallocate when done; never touch the VM password in `.env`.
- This repo never depends on the `nanosandbox` workspace; `nanosandbox`
  depends on crates here only under `cfg(windows)`.
- Do not push, open PRs, or publish without the user's go-ahead.
- Commit messages end with the attribution line the session specifies.
