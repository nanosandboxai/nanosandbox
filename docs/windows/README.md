# Windows backend: design and history

The user guide is [`docs/windows.md`](../windows.md); rules for working on the
code are in [`windows/AGENTS.md`](../../windows/AGENTS.md).

| File | What |
|---|---|
| [`windows-runtime-analysis-and-design.md`](windows-runtime-analysis-and-design.md) | the design: why WHP through libkrun, and how |
| [`spike-results.md`](spike-results.md) | what the first WHP boots proved, with measurements |
| [`roadmap.md`](roadmap.md), [`epics.md`](epics.md) | the plan and its `WIN-<n>` issues |
| [`upstream/`](upstream/) | texts for pull requests to libkrun |
| [`superpowers/plans/`](superpowers/plans/) | the first implementation plan |
| [`history/`](history/) | issues and pull requests from when the Windows backend had a repository of its own, as text |

The code came here with pull request #436. `git fetch origin pull/436/head` gets
the commits from before it (`git log 19b76a4e`).
