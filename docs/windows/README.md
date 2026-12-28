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
| [`history/`](history/) | issues and pull requests of the former `nanosanbox-win` repository, as text |

That repository was merged into this one with its commits:
`git log -- windows/` shows the merge, `git log 19b76a4e` what came before it.
