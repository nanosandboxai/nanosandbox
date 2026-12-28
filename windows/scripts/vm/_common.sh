#!/usr/bin/env bash
# Shared settings for the Windows test VM helpers. Source, don't run.
VM_SUB=${VM_SUB:-Bakeries}
VM_RG=${VM_RG:-rg-softbake-nanosandbox-dev}
VM_NAME=${VM_NAME:-nanosb-dev-win11-1}

# Run a PowerShell script file on the VM (as SYSTEM) and print its output.
vm_run_ps() {
  az vm run-command invoke --subscription "$VM_SUB" -g "$VM_RG" -n "$VM_NAME" \
    --command-id RunPowerShellScript --scripts @"$1" --query "value[0].message" -o tsv
}
