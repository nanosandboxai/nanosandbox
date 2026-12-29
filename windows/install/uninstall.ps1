<#
.SYNOPSIS
  Remove what install.ps1 added (per user, no admin).

.DESCRIPTION
  Reads <home>\install.json and removes the installed files from <home>\bin,
  the bin directory from the user PATH if install.ps1 added it, and the
  record itself. Sandboxes, images and other data in <home> are kept unless
  -RemoveData is given; with -RemoveData the whole home directory is removed
  if install.ps1 created it. Running sandboxes should be stopped first
  (`nanosb ps`); files in use make the uninstall fail without partial PATH
  changes.

  The Windows Hypervisor Platform feature is left on: other software may use
  it. Turn it off with
  `Disable-WindowsOptionalFeature -Online -FeatureName HypervisorPlatform` (admin).
#>
[CmdletBinding()]
param([switch]$RemoveData)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

$home_ = if ($env:NANOSB_HOME) { $env:NANOSB_HOME } else { Join-Path $env:USERPROFILE '.nanosandbox' }
$record = Join-Path $home_ 'install.json'
if (-not (Test-Path $record)) { throw "no install record at ${record}: nothing to uninstall" }
$rec = Get-Content $record -Raw | ConvertFrom-Json

# Files first: if one is in use, stop before touching PATH.
foreach ($f in $rec.files) {
  $p = Join-Path $rec.bin $f
  if (Test-Path $p) { Remove-Item -Force $p }
}
if ((Test-Path $rec.bin) -and -not (Get-ChildItem -Force $rec.bin)) { Remove-Item -Force $rec.bin }
Write-Host "removed $(@($rec.files).Count) files from $($rec.bin)"

if ($rec.added_path) {
  $userPath = [Environment]::GetEnvironmentVariable('Path', 'User')
  if (-not $userPath) { $userPath = '' }
  $suffix = if ($rec.PSObject.Properties['path_suffix']) { $rec.path_suffix } else { $null }
  if ($suffix -and $userPath.EndsWith($suffix)) {
    # Unchanged since install: undo exactly what was appended.
    $newPath = $userPath.Substring(0, $userPath.Length - $suffix.Length)
  } else {
    # Edited since install: drop only our entry, keep everything else as is.
    $newPath = (($userPath -split ';') | Where-Object { $_ -ne $rec.bin }) -join ';'
  }
  [Environment]::SetEnvironmentVariable('Path', $newPath, 'User')
  Write-Host "removed $($rec.bin) from the user PATH"
}

# The Apps & features entry nanosb-win-setup install (the winget package)
# registers, when it belongs to this install.
$arpKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\nanosandbox'
$arp = Get-ItemProperty -LiteralPath $arpKey -ErrorAction SilentlyContinue
if ($arp -and $arp.PSObject.Properties['InstallLocation'] -and $arp.InstallLocation -eq $rec.home) {
  Remove-Item -LiteralPath $arpKey -Force
}

Remove-Item -Force $record
$marker = Join-Path $rec.home '.nanosb-created'
if ($RemoveData) {
  if (Test-Path $marker) {
    Remove-Item -Recurse -Force $rec.home
    Write-Host "removed $($rec.home)"
  } else {
    Write-Warning "$($rec.home) existed before install; left in place"
  }
} elseif (Test-Path $rec.home) {
  # Nothing left but our marker: remove the empty home.
  $left = @(Get-ChildItem -Force $rec.home | Where-Object { $_.Name -ne '.nanosb-created' })
  if (-not $left) { Remove-Item -Recurse -Force $rec.home }
}
Write-Host 'nanosandbox uninstalled.'
