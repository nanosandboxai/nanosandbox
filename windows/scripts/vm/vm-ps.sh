#!/usr/bin/env bash
# Run a PowerShell script file on the Windows test VM (as SYSTEM).
# Usage: vm-ps.sh path/to/script.ps1
set -euo pipefail
. "$(dirname "$0")/_common.sh"
vm_run_ps "$1"
