#!/usr/bin/env bash
# Create the Windows 11 test VM for the nanosandbox Windows (WHP) work.
# Generates a random admin password into ./.env (git-ignored, mode 600) on
# first run, then creates the VM with it. Never prints the password.
set -euo pipefail

cd "$(dirname "$0")/.."

SUB=Bakeries
RG=rg-softbake-nanosandbox-dev
VM=nanosb-dev-win11-1
SUBNET=/subscriptions/baf37683-b0ea-4bf6-a9dc-ce8250db6c7e/resourceGroups/rg-softbake-nanosandbox-dev/providers/Microsoft.Network/virtualNetworks/nanosb-dev-vnet/subnets/sandbox

umask 077
touch .env
if ! grep -q '^AZURE_WIN11_ADMIN_PASSWORD=' .env; then
  # 24 random alphanumerics plus a fixed suffix that guarantees Windows'
  # upper/lower/digit/special complexity rule.
  # (openssl writes a finite stream, so no SIGPIPE under pipefail.)
  pw="$(openssl rand -base64 48 | LC_ALL=C tr -dc 'A-Za-z0-9' | cut -c1-24)Aa1!"
  printf 'AZURE_WIN11_ADMIN_USER=nanosbadmin\nAZURE_WIN11_ADMIN_PASSWORD=%s\n' "$pw" >> .env
  unset pw
  echo "Wrote admin credentials to $(pwd)/.env"
fi
chmod 600 .env

AZURE_WIN11_ADMIN_PASSWORD="$(grep '^AZURE_WIN11_ADMIN_PASSWORD=' .env | head -1 | cut -d= -f2-)"

az vm create --subscription "$SUB" -g "$RG" -n "$VM" --location swedencentral \
  --image MicrosoftWindowsDesktop:windows-11:win11-25h2-pro:latest \
  --size Standard_D4s_v6 --disk-controller-type NVMe \
  --security-type TrustedLaunch --enable-secure-boot true --enable-vtpm true \
  --license-type Windows_Client \
  --computer-name nanosbwin11 \
  --admin-username nanosbadmin --admin-password "$AZURE_WIN11_ADMIN_PASSWORD" \
  --subnet "$SUBNET" --public-ip-address "" --nsg "" \
  --os-disk-size-gb 256 --storage-sku Premium_LRS \
  --tags purpose=windows-whp-spike owner=nanosandbox -o table

# Nightly auto-shutdown (19:00 UTC) so an idle VM stops billing for compute.
az vm auto-shutdown --subscription "$SUB" -g "$RG" -n "$VM" --time 1900 -o none
echo "VM $VM created; auto-shutdown 19:00 UTC."
