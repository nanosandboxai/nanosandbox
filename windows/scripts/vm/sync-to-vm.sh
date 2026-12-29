#!/usr/bin/env bash
# Copy a local git checkout's work to the Windows test VM without pushing:
# the VM clones the public repo, resets to BASE, applies BASE..HEAD with
# `git am`, then applies anything STAGED on top (uncommitted there).
# Unstaged and untracked files are NOT synced: `git add -A` first.
# Fails unless the VM then has exactly the files of HEAD and the index.
#
# Env:
#   SRC      local checkout            (default: the one this script is in)
#   BASE     commit that exists on the public remote and is an ancestor of HEAD
#            (default: the last commit that is on the remote; a merge that
#            is not there must be pushed first)
#   REMOTE   public clone URL          (default: SRC's origin)
#   VM_DIR   directory on the VM       (default C:\dev\nanosandbox)
set -euo pipefail
. "$(dirname "$0")/_common.sh"
SRC=${SRC:-$(git -C "$(dirname "$0")" rev-parse --show-toplevel)}
BASE=${BASE:-$(resolve_base "$SRC")}
REMOTE=${REMOTE:-$(git -C "$SRC" remote get-url origin)}
VM_DIR=${VM_DIR:-'C:\dev\nanosandbox'}
BRANCH=$(git -C "$SRC" rev-parse --abbrev-ref HEAD)
[ "$BRANCH" != HEAD ] || BRANCH=sync   # a detached HEAD, as in CI
B64=$(git -C "$SRC" format-patch --stdout "$BASE"..HEAD | gzip -9 -c | base64 | tr -d '\n')
S64=$(git -C "$SRC" diff --cached --binary HEAD | gzip -9 -c | base64 | tr -d '\n')
TREE=$(git -C "$SRC" write-tree)
D=$(mktemp -d); trap 'rm -rf "$D"' EXIT
cat > "$D/sync.ps1" <<EOF
\$ErrorActionPreference = 'Continue'
# A git that fails ends the script: what follows would test older files.
function Check(\$what) { if (\$LASTEXITCODE -ne 0) { "ERROR: \$what failed (exit \$LASTEXITCODE)"; exit 1 } }
\$env:Path = "C:\Program Files\Git\cmd;" + \$env:Path
git config --global core.autocrlf false
git config --global user.name sync; git config --global user.email sync@localhost
git config --global --add safe.directory '*'
if (-not (Test-Path '$VM_DIR\.git')) { git clone -q '$REMOTE' '$VM_DIR'; Check 'git clone' }
Set-Location '$VM_DIR'
cmd /c "git am --abort 2>nul"
cmd /c "git reset -q --hard 2>nul"
cmd /c "git clean -qfd -e target 2>nul"
git fetch -q origin; Check 'git fetch'
# By its id, too: a tag's commit need not be on a branch.
git fetch -q origin $BASE; Check 'git fetch of $BASE'
git checkout -q -B '$BRANCH' $BASE; Check 'git checkout'
function Unpack(\$b64, \$path) {
  \$bytes = [Convert]::FromBase64String(\$b64)
  \$in = New-Object IO.MemoryStream(,\$bytes)
  \$gz = New-Object IO.Compression.GZipStream(\$in, [IO.Compression.CompressionMode]::Decompress)
  \$fs = [IO.File]::Create(\$path); \$gz.CopyTo(\$fs); \$fs.Close()
}
Unpack '$B64' 'C:\dev\seam.patch'
if ((Get-Item C:\dev\seam.patch).Length -gt 0) { git am -q --committer-date-is-author-date C:\dev\seam.patch; Check 'git am' }
Unpack '$S64' 'C:\dev\staged.patch'
if ((Get-Item C:\dev\staged.patch).Length -gt 0) { git apply --index C:\dev\staged.patch; Check 'git apply'; "staged changes applied" }
git log --oneline -1
"SYNCED " + (git write-tree)
EOF
OUT=$(vm_run_ps "$D/sync.ps1")
printf '%s\n' "$OUT"
if ! grep -q "^SYNCED $TREE" <<<"$OUT"; then
  echo "error: the VM does not have the files of $SRC (tree $TREE)" >&2
  exit 1
fi
