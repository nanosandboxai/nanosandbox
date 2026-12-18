<#
.SYNOPSIS
  End-to-end test of scripts/desktop/install-desktop.ps1 and
  uninstall-desktop.ps1 on Windows, as the current user (no admin).

.DESCRIPTION
  Installs -Setup (a freshly built nanosandbox-desktop setup.exe) through
  install-desktop.ps1 with NANOSB_DESKTOP_ASSET + a checksums file, checks the
  installed exe and the HKCU uninstall entry, then uninstalls with
  uninstall-desktop.ps1 and checks both are gone. Also checks: a checksum
  mismatch and Arm64 are refused before anything is installed, the app data
  ($NANOSB_HOME\desktop) is kept by default and removed with -RemoveData,
  the CLI's files ($NANOSB_HOME\bin) are never touched, and the installer
  writes nothing into $NANOSB_HOME. Prints DESKTOP_INSTALLER_TEST_OK.

  Needs a machine without the desktop app installed for this user (CI).
  Run by ci.yml `desktop-windows` and release.yml `build-desktop-windows`.

.EXAMPLE
  pwsh -NoProfile -File test/test_desktop_installer.ps1 -Setup target\desktop-release\bundle\nsis\Nanosandbox_0.4.0_x64-setup.exe
#>
param([Parameter(Mandatory)] [string]$Setup)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
function Assert($cond, [string]$msg) { if (-not $cond) { throw "ASSERT: $msg" } }

$root = Split-Path -Parent $PSScriptRoot
$install = Join-Path $root 'scripts\desktop\install-desktop.ps1'
$uninstall = Join-Path $root 'scripts\desktop\uninstall-desktop.ps1'
$key = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\Nanosandbox'
$asset = 'nanosandbox-desktop-windows-amd64-setup.exe'

Assert (-not (Test-Path $key)) "the desktop app is already installed for this user ($key); this test needs a clean profile"

# Runs a script in a child pwsh; returns its exit code and output.
function Invoke-Script([string]$script, [string[]]$arguments) {
  # The child's errors (stderr) are output here, not a failure of this script.
  $ErrorActionPreference = 'Continue'
  $out = & pwsh -NoProfile -ExecutionPolicy Bypass -File $script @arguments 2>&1 | Out-String
  $code = $LASTEXITCODE
  Write-Host $out
  return [pscustomobject]@{ Code = $code; Out = $out }
}

$work = Join-Path ([IO.Path]::GetTempPath()) "nanosb-desktop-installer-test-$([guid]::NewGuid().ToString('N'))"
New-Item -ItemType Directory -Force -Path $work | Out-Null
$saved = @{}
foreach ($n in 'NANOSB_HOME', 'NANOSB_DESKTOP_ASSET', 'NANOSB_DESKTOP_CHECKSUMS', 'NANOSB_DESKTOP_ARCH', 'NANOSB_DESKTOP_WINBUILD', 'PURGE_DESKTOP_DATA') {
  $saved[$n] = [Environment]::GetEnvironmentVariable($n, 'Process')
}
try {
  $nanosbHome = Join-Path $work 'home'
  $env:NANOSB_HOME = $nanosbHome
  # CI runners are Windows Server (build 20348 on 2022): pass the Windows 11 check.
  if ([Environment]::OSVersion.Version.Build -lt 22000) { $env:NANOSB_DESKTOP_WINBUILD = '22631' }

  $local = Join-Path $work $asset
  Copy-Item -LiteralPath $Setup -Destination $local
  $sums = Join-Path $work 'checksums-desktop.sha256'
  $hash = (Get-FileHash -Algorithm SHA256 -LiteralPath $local).Hash.ToLowerInvariant()
  Set-Content -LiteralPath $sums -Value "$hash  ./$asset" -Encoding ascii
  $env:NANOSB_DESKTOP_ASSET = $local
  $env:NANOSB_DESKTOP_CHECKSUMS = $sums

  # 1. A checksum mismatch is refused before anything runs.
  $bad = Join-Path $work 'bad.sha256'
  Set-Content -LiteralPath $bad -Value "$('0' * 64)  ./$asset" -Encoding ascii
  $env:NANOSB_DESKTOP_CHECKSUMS = $bad
  $r = Invoke-Script $install @('-EnableHypervisorPlatform', 'No')
  Assert ($r.Code -ne 0) 'a checksum mismatch was not refused'
  Assert ($r.Out -like '*Checksum mismatch*') 'the mismatch message is missing'
  Assert (-not (Test-Path $key)) 'a refused install registered the app'
  $env:NANOSB_DESKTOP_CHECKSUMS = $sums

  # 2. Arm64 is refused.
  $env:NANOSB_DESKTOP_ARCH = 'ARM64'
  $r = Invoke-Script $install @('-EnableHypervisorPlatform', 'No')
  Assert ($r.Code -ne 0) 'Arm64 was not refused'
  Assert ($r.Out -like '*Arm64*') 'the Arm64 message is missing'
  Assert (-not (Test-Path $key)) 'a refused install registered the app'
  Remove-Item Env:\NANOSB_DESKTOP_ARCH

  # 3. Install.
  $r = Invoke-Script $install @('-EnableHypervisorPlatform', 'No')
  Assert ($r.Code -eq 0) "install-desktop.ps1 failed (exit $($r.Code))"
  Assert (Test-Path $key) 'no HKCU uninstall entry after the install'
  $entry = Get-ItemProperty -LiteralPath $key
  $icon = ($entry.DisplayIcon -replace ',\s*-?\d+$', '').Trim().Trim('"')
  Assert (Test-Path -LiteralPath $icon -PathType Leaf) "the installed exe is missing: $icon"
  Assert ($icon -like "$env:LOCALAPPDATA\*") "the app is not installed per user: $icon"
  $dir = Split-Path -Parent $icon
  Assert (-not (Test-Path $nanosbHome)) 'install-desktop.ps1 wrote into NANOSB_HOME'

  # 4. Uninstall, keeping the app data; the CLI's files are never touched.
  $data = Join-Path $nanosbHome 'desktop'
  New-Item -ItemType Directory -Force -Path $data, (Join-Path $nanosbHome 'bin') | Out-Null
  Set-Content -LiteralPath (Join-Path $data 'settings.json') -Value '{}'
  Set-Content -LiteralPath (Join-Path $nanosbHome 'bin\nanosb.exe') -Value 'cli'
  $env:PURGE_DESKTOP_DATA = '0'
  $r = Invoke-Script $uninstall @()
  Assert ($r.Code -eq 0) "uninstall-desktop.ps1 failed (exit $($r.Code))"
  Assert (-not (Test-Path $key)) 'the HKCU uninstall entry is still there'
  Assert (-not (Test-Path -LiteralPath $icon)) "the exe is still there: $icon"
  Assert (-not (Test-Path -LiteralPath $dir)) "the install folder is still there: $dir"
  Assert (Test-Path (Join-Path $data 'settings.json')) 'the app data was removed without -RemoveData'
  Assert (Test-Path (Join-Path $nanosbHome 'bin\nanosb.exe')) "the CLI's files were touched"

  # 5. Install again, uninstall with -RemoveData: only $NANOSB_HOME\desktop goes.
  Remove-Item Env:\PURGE_DESKTOP_DATA
  $r = Invoke-Script $install @('-EnableHypervisorPlatform', 'No')
  Assert ($r.Code -eq 0) "the second install failed (exit $($r.Code))"
  Assert (Test-Path $key) 'no HKCU uninstall entry after the second install'
  $r = Invoke-Script $uninstall @('-RemoveData')
  Assert ($r.Code -eq 0) "uninstall-desktop.ps1 -RemoveData failed (exit $($r.Code))"
  Assert (-not (Test-Path $key)) 'the HKCU uninstall entry is still there (-RemoveData)'
  Assert (-not (Test-Path -LiteralPath $data)) 'the app data is still there after -RemoveData'
  Assert (Test-Path (Join-Path $nanosbHome 'bin\nanosb.exe')) "-RemoveData touched the CLI's files"

  # 6. Nothing installed: says so and succeeds.
  $r = Invoke-Script $uninstall @()
  Assert ($r.Code -eq 0) "uninstall-desktop.ps1 without an install failed (exit $($r.Code))"
  Assert ($r.Out -like '*No desktop app install found*') 'the nothing-installed message is missing'

  Write-Host 'DESKTOP_INSTALLER_TEST_OK'
} finally {
  foreach ($n in $saved.Keys) { [Environment]::SetEnvironmentVariable($n, $saved[$n], 'Process') }
  Remove-Item -Recurse -Force -LiteralPath $work -ErrorAction SilentlyContinue
}
