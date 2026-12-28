#!/usr/bin/env bash
# Run cargo on the Windows test VM. Thin wrapper over vm-exec.sh.
# Usage: vm-cargo.sh [--as system|user|admin] "<cargo args>" [tail-lines]
# Env:   VM_DIR   repo directory on the VM (default C:\dev\nanosandbox)
set -euo pipefail
AS=system
if [ "${1:-}" = "--as" ]; then AS=$2; shift 2; fi
ARGS=$1; TAIL=${2:-40}
exec "$(dirname "$0")/vm-exec.sh" --as "$AS" --tail "$TAIL" --dir "${VM_DIR:-C:\\dev\\nanosandbox}" -- cargo $ARGS
