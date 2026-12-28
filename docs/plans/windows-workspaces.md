# Project workspaces on Windows

> **Status:** implemented for 0.4.0: both modes (`isolated`, `shared`) ship; see `docs/windows.md`.
>
> **Superseded for the desktop app and the TUI** (2026-12-26): they share the
> host's clone of the project into the sandbox on Windows too, as on macOS and
> Linux. What follows holds for `nanosb apply` and the desktop's *Import
> sandbox.yml*.
>
> **Superseded: the default** (2026-12-27): without a `mode` in the file the project
> folder itself is shared, as on macOS and Linux. `isolated` is optional.
>
> **Superseded for a folder that is no git repository** (2026-12-26): it is shared,
> as on macOS and Linux, never snapshotted. The guest's branch comes to
> `refs/nanosb/<id>` at every stop, whatever `auto_sync` says. `docs/windows.md`
> has what holds now.

A sandbox with a `project:` gets the project in one of two modes
(`workspace.mode` in `sandbox.yml`):

```yaml
sandboxes:
  agent:
    image: docker.io/alpine/git:latest
    project:
      path: 'C:\src\my-repo'
      mount_point: /work        # default /home/developer
      branch: sb/my-task        # default nanosb/<sandbox id>
      auto_sync: true           # default false
    workspace:
      mode: isolated            # default; or: shared
```

## Isolated (default)

The sandbox works on its own clone **on the guest's disk** (`rw.ext4`), not
on a share from NTFS, so none of the share limits below apply.

- At boot the host bundles the project (`git bundle`) and the guest clones it
  at `mount_point` and checks out the sandbox branch (the host's branch of
  that name when it exists, else the host's `HEAD`). The image needs `git`.
- A project directory that is not a git repository is snapshotted into a git
  directory of the sandbox's own (`node_modules/`, `target/`, `.venv/`,
  `venv/`, `__pycache__/` and `.env` left out); the directory itself is never
  modified.
- Changes move by git over the exec channel:
  - host to guest: new host commits appear in the guest as
    `refs/remotes/host/*` (merge or rebase them in the guest);
  - guest to host: the sandbox branch is fetched into the project repository
    as `refs/heads/<branch>` (as `refs/nanosb/<branch>` if the project has that
    branch checked out). Uncommitted guest changes stay in the guest.
- `auto_sync: true`: both directions run as changes appear (every 2 s) and
  once more when the sandbox stops. `auto_sync: false`: the project
  repository is never written.
- The clone lives as long as the sandbox: stop/start keeps it; `nanosb rm`
  deletes it.

## Shared (best effort)

`mode: shared` mounts the project directory itself at `mount_point` over
virtio-fs from NTFS. Guest writes land in the project directory at once.
Limits, as measured on Windows 11 (`windows_workspace_live`):

| Concern | Behaviour |
|---|---|
| Case | Names that differ only by case are one file, as on Windows and macOS: the project directory is mounted as it is. (Until 0.4.0-rc5 it was made case-sensitive, and stays so.) Only nanosandbox's own folders, its clones among them, are made case-sensitive. |
| Modes | `chmod` in the guest reads back (`chmod 755` then `stat` gives `755`). NTFS has no POSIX modes or owners: Windows programs ignore them, and files created on the host start with modes synthesised by the share. |
| Symlinks | `ln -s` works without Developer Mode or elevation: links are WSL-style `LX_SYMLINK` reparse points that the guest resolves. Windows programs do not follow them. |
| CRLF | Bytes pass through unchanged. A checkout made on the host with `core.autocrlf=true` has CRLF line endings, which git in the guest is told of (`core.autocrlf=input`), so nothing shows as modified. |
| Notifications | Host edits are visible to the next read in the guest, but inotify watchers in the guest are not told about them (virtio-fs carries no change notifications). File watchers and hot reload need polling. |
| Performance | Every file operation crosses the VM boundary; trees with many small files (`node_modules`) are slow. Prefer the isolated mode for them. |
