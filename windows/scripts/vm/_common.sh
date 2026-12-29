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

# The commit the VM checks out before it applies the local commits of <repo>:
# the nearest one that is on the remote. `git format-patch` leaves merges out,
# so a merge that is not on the remote can't be sent.
resolve_base() {  # <repo>
  local first base
  # A branch that is gone from the remote is no place the VM can fetch from.
  git -C "$1" fetch -q --prune origin || return 1
  first="$(git -C "$1" rev-list --topo-order --reverse HEAD --not --remotes=origin | head -n 1)"
  if [ -z "$first" ]; then git -C "$1" rev-parse HEAD; return; fi
  if [ -n "$(git -C "$1" rev-list --merges HEAD --not --remotes=origin)" ]; then
    echo "error: there is a merge that is not on the remote, and patches leave merges out; push the branch first" >&2
    return 1
  fi
  base="$(git -C "$1" rev-parse "$first^")" || return 1
  echo "$base"
}
