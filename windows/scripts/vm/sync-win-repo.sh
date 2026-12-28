#!/usr/bin/env bash
# Copy this repository's working tree (tracked + new, non-ignored files) to
# the Windows test VM without pushing: the repo is private, so the VM cannot
# clone it. Ships one tar.gz through vm-put.sh and unpacks it into VM_DIR,
# replacing the previous copy but keeping VM_DIR\target (build cache).
#
# Usage: sync-win-repo.sh            (VM_DIR default C:\dev\nanosanbox-win)
set -euo pipefail
. "$(dirname "$0")/_common.sh"
ROOT=$(git -C "$(dirname "$0")" rev-parse --show-toplevel)
VM_DIR=${VM_DIR:-'C:\dev\nanosanbox-win'}
D=$(mktemp -d); trap 'rm -rf "$D"' EXIT
( cd "$ROOT" && git ls-files -co --exclude-standard -z | COPYFILE_DISABLE=1 tar --null -T - -czf "$D/src.tgz" )
"$(dirname "$0")/vm-put.sh" "$D/src.tgz" 'C:\dev\nanosanbox-win-src.tgz'
cat > "$D/unpack.ps1" <<PS
\$ErrorActionPreference = 'Stop'
\$dir = '$VM_DIR'
New-Item -ItemType Directory -Force -Path \$dir | Out-Null
Get-ChildItem -Force -Path \$dir | Where-Object { \$_.Name -ne 'target' } | Remove-Item -Recurse -Force
tar -xzf 'C:\dev\nanosanbox-win-src.tgz' -C \$dir
Remove-Item 'C:\dev\nanosanbox-win-src.tgz'
"synced: " + (Get-ChildItem -Recurse -File -Path \$dir -Exclude target | Where-Object { \$_.FullName -notlike "\$dir\target\*" } | Measure-Object).Count + " files"
PS
vm_run_ps "$D/unpack.ps1"
