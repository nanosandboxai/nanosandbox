#!/usr/bin/env bash
# Print the power state of the Windows test VM.
set -euo pipefail
. "$(dirname "$0")/_common.sh"
az vm show --subscription "$VM_SUB" -g "$VM_RG" -n "$VM_NAME" -d --query powerState -o tsv
