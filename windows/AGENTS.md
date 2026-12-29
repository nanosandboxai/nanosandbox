# AGENTS.md: the Windows backend

What is specific to `windows/`. The rules of the root [`AGENTS.md`](../AGENTS.md)
apply here too, "Definition of done" and the commit rules among them.

Skill: `windows-porting-rules` (in `.claude/skills/`).
Design and history: [`docs/windows/`](../docs/windows/).

- Target: Windows 11 x64; native WHP through libkrun 2.0; no admin at run time;
  protocol v1.0.0 unchanged.
- **PASS on Windows** means the maintainers' Windows test machine, **as the
  normal user**, unless the item is explicitly about another context.
  `windows-latest` counts only where no microVM is needed.
- Never put a password in an `.env` at the root of the repository: `nanosb` gives
  the `.env` of the folder it is started in to its sandboxes.
- `crates/*` depend on no other crate of the workspace; the others depend on them
  only under `cfg(windows)` (`scripts/check-win-layering.sh`).
- Upstream breakage is fixed with a patch in `deps/`. When a libkrun patch
  changes, look at its counterpart in the fork
  (`runtime/scripts/patches/README.md`).
- The `.patch` files are byte-exact inputs (`.gitattributes`); do not reformat them.
- Do not push, open pull requests, publish or start the test machine without the
  user's go-ahead.
