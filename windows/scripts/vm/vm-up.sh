#!/usr/bin/env bash
# Start the Windows test VM and wait until it answers a command.
set -euo pipefail
. "$(dirname "$0")/_common.sh"
az vm start --subscription "$VM_SUB" -g "$VM_RG" -n "$VM_NAME" -o none
T=$(mktemp); echo '"ready: " + $env:COMPUTERNAME' > "$T"
vm_run_ps "$T"; rm -f "$T"
