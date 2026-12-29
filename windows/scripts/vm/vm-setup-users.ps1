# One-time, idempotent VM setup so test runs can execute as the local user
# `nanosbadmin` (not only as SYSTEM). Run with: ./vm-ps.sh vm-setup-users.ps1
$ErrorActionPreference = 'Continue'
$user = 'nanosbadmin'

# The user exists (created with the VM) and may log on as a batch job (S4U tasks).
$u = Get-LocalUser -Name $user -ErrorAction SilentlyContinue
if (-not $u) { "ERROR: local user $user not found"; exit 1 }
"user: $user enabled=$($u.Enabled) admin=" + [bool](Get-LocalGroupMember Administrators | Where-Object { $_.Name -like "*\$user" })

# Toolchain and work dirs writable by Users: cargo writes its registry cache
# under CARGO_HOME, rustup takes lock files, builds write target dirs.
New-Item -ItemType Directory -Force C:\dev\runs | Out-Null
foreach ($p in 'C:\rust', 'C:\dev') {
  icacls $p /grant '*S-1-5-32-545:(OI)(CI)M' /T /C /Q | Out-Null   # BUILTIN\Users
  "granted Users:Modify on $p"
}
"setup ok"
