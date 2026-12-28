# A home volume for every project (nanosandboxai/cloud#119, step C)

**Goal:** a new sandbox of a project has the files, tools and settings of the last one, without any choice.

**Decided by the owner:** the home itself is the volume, and the project's code is a folder inside it, `/home/developer/<project>`
(V17, 2026-12-28). Agent sign-ins stay outside the volume (V8). A second sandbox is offered a copy (V5). It ships after 0.4.0.
A user's own machine is called a **device**.

## What is true today (checked on 2026-12-28)

- **The desktop app already mounts the project at `/home/developer/<project>`**: `project_mount_point` in
  `desktop/src-tauri/src/new_agent.rs`. Agents run there, and conversations are found by that folder (`resume.rs`).
- The CLI, the TUI and `sandbox.yml` mount it at `/home/developer`: `default_project_mount_point` in `runtime-config`,
  `src/tui/run.rs`, `crates/host/src/clone_ops.rs`.
- Every sandbox stores its own mount point. So a new default changes new sandboxes only, and existing ones keep their
  folder and their conversations.
- The agents' own folders (`~/.claude`, `~/.codex`, …) are host folders of the sandbox, `state/`, mounted over the home
  (`agent_state_dirs` in `mount_planner.rs`). Sign-ins are therefore outside a home volume already. **So are the
  conversations**, and they are kept per sandbox, not per project.

## Steps, one pull request each

| | What | Done when |
|---|---|---|
| **C1** | The project is a folder inside the home everywhere. `project_mount_point` moves to the shared crate and is used by the CLI, the TUI and `sandbox.yml` when it names no `mount_point`. `/discard`, `/apply` and `/sync` use the sandbox's own mount point, not the home | A sandbox made by the TUI and one made by the desktop have the same folders. A sandbox from before starts and resumes as before. `mount_point: /home/developer` in `sandbox.yml` still works |
| **C2** | A home volume for each project, by default, in the CLI, TUI and desktop. Named after the project, 16 GiB, sparse. In use: ask, with "Start with a copy" first. `nanosb apply` cannot ask: the sandbox starts with a home that ends with it, as before, and says so, because files with several agents for one project must go on working. `home_volume` in `sandbox.yml` decides it: `true`, `copy` or `false` | A file in the home, outside the project's folder, is in the next sandbox of the project. Two sandboxes of one project start, the second with a copy |
| **C3** | Conversations in the volume, sign-ins outside. Per agent: which files are the sign-in, and does it still work when the agent renews it by replacing the file? | For each agent, a real sandbox signs in, renews and is replaced: the conversation is there, and no sign-in file is in the volume. An agent that fails keeps its folder outside, as today, and the docs say so |

C1 and C2 do not need C3: until then conversations stay as they are today.

**C3 as built:** the conversation folders are mounted from the volume over the agent's own folder
([decision](../../decisions/shared-volumes.md#conversations-in-sign-ins-out)). OpenCode, Crush and Aider keep theirs outside. Tested with real
VMs and made-up files for every agent. A real sign-in and its renewal are not tested yet.
No sign-in of any other agent or known tool gets into a home volume either ([rule](../../decisions/shared-volumes.md#no-sign-ins-of-anything-else)).

## Rules

- **The user's own folder is never moved.** The project's folder stays a mount of the user's folder or of its clone. Only the
  home around it is the volume. Moving the clone into the volume is part of the hand-over to the cloud (#120).
- **No volume without a project.** A sandbox without one gets no home volume until projects exist in the cloud (#260 there). Each
  would otherwise compete for the same volume.
- **Nothing is sent anywhere.** A home volume is local. Sharing is off until the user turns it on (V9).
- **Only on a disk root**, as every shared volume.

## Risks

| Risk | What reduces it |
|---|---|
| A mount point inside a volume: the project's folder is mounted over an empty folder of the volume | The guest makes the folder first. A test starts a second project in the same volume's copy |
| Agents that stored absolute paths (`/home/developer`) in their settings | Settings are per sandbox today, and only new sandboxes change |
| `sandbox.yml` files that rely on the code being the home | An explicit `mount_point` wins. The release notes say it in the first lines, with the one line that brings the old folder back |
| ext4 on Linux and Windows: a whole copy at each stop | Said in the docs. The setting turns the home volume off |

## Auditing

No: this changes nothing in the cloud.
