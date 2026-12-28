#!/usr/bin/env bash
# Deallocate the Windows test VM (stops compute billing; disk is kept).
set -euo pipefail
. "$(dirname "$0")/_common.sh"
az vm deallocate --subscription "$VM_SUB" -g "$VM_RG" -n "$VM_NAME" --no-wait
echo "deallocate requested for $VM_NAME"
