<#
.SYNOPSIS
  Nanosandbox Desktop uninstaller for Windows (per user, no admin).

.DESCRIPTION
  The Windows counterpart of uninstall-desktop.sh. Removes what
  install-desktop.ps1 (or the downloaded setup.exe) installed: it finds the
  app's NSIS uninstaller through its HKCU uninstall entry and runs it
  silently. That removes %LOCALAPPDATA%\Nanosandbox, the Start menu shortcut
  and the Apps & features entry.

  It stops nothing: it refuses while the app runs (quit it first), and
  running sandboxes keep running.

  The app's own data, $NANOSB_HOME\desktop (its runtime copy, settings,
  secret store), is kept unless -RemoveData or PURGE_DESKTOP_DATA=1 (or you
  answer yes at the prompt). The shared data (sandboxes, images, volumes)
  and the CLI's files ($NANOSB_HOME\bin) are never removed.

.EXAMPLE
  powershell -ExecutionPolicy Bypass -c "irm https://github.com/nanosandboxai/nanosandbox/releases/latest/download/uninstall-desktop.ps1 | iex"

.EXAMPLE
  powershell -ExecutionPolicy Bypass -File uninstall-desktop.ps1 -RemoveData

.NOTES
  Environment variables:
    PURGE_DESKTOP_DATA=1|0  remove / keep $NANOSB_HOME\desktop without asking
                            (-RemoveData is the same as 1)
    NANOSB_HOME             default %USERPROFILE%\.nanosandbox
                            (NANOSANDBOX_HOME accepted)

  Failures throw: `powershell -File` / `-c` then exits with code 1.
#>
[CmdletBinding()]
param(
  # Also remove $NANOSB_HOME\desktop (the app's runtime copy, settings and secret store).
  [switch]$RemoveData
)
# Nothing else runs at the top level: under `irm | iex` this script runs in
# the caller's own scope, so the preferences and strict mode are set inside
# Uninstall-NanosandboxDesktop, where they end with it.

function Write-Info([string]$m) { Write-Host "  $m" }
function Write-Ok([string]$m) { Write-Host "  [OK] $m" -ForegroundColor Green }
function Write-Warn([string]$m) { Write-Host "  [WARN] $m" -ForegroundColor Yellow }
function Write-Header([string]$m) { Write-Host ''; Write-Host "==> $m" -ForegroundColor Blue }

# Tauri's NSIS template registers the app under ...\Uninstall\<productName>.
function Get-UninstallKeyPath { 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\Nanosandbox' }

# The uninstaller's path from UninstallString, without quotes or arguments.
function Get-UninstallerFromEntry($entry) {
  $props = $entry.PSObject.Properties
  if (-not ($props['UninstallString'] -and $entry.UninstallString)) { return '' }
  $u = $entry.UninstallString.Trim()
  if ($u.StartsWith('"')) {
    $end = $u.IndexOf('"', 1)
    if ($end -lt 0) { return $u.Trim('"') }
    return $u.Substring(1, $end - 1)
  }
  $i = $u.ToLowerInvariant().IndexOf('.exe')
  if ($i -ge 0) { return $u.Substring(0, $i + 4) }
  return $u
}

# The app's install folder: InstallLocation, else the uninstaller's folder.
function Get-InstallDirFromEntry($entry) {
  $props = $entry.PSObject.Properties
  if ($props['InstallLocation'] -and $entry.InstallLocation) {
    return $entry.InstallLocation.Trim().Trim('"').TrimEnd('\')
  }
  $u = Get-UninstallerFromEntry $entry
  if ($u) { return Split-Path -Parent $u }
  return ''
}

# The installed app's exe: DisplayIcon, else <install folder>\nanosb-desktop.exe.
function Get-AppExeFromEntry($entry) {
  $props = $entry.PSObject.Properties
  if ($props['DisplayIcon'] -and $entry.DisplayIcon) {
    $p = ($entry.DisplayIcon.Trim() -replace ',\s*-?\d+$', '').Trim().Trim('"')
    if ($p -like '*.exe') { return $p }
  }
  $dir = Get-InstallDirFromEntry $entry
  if ($dir) { return Join-Path $dir 'nanosb-desktop.exe' }
  return ''
}

# Runs a program, waits for it and returns its exit code (Start-Process
# -PassThru can report no ExitCode on Windows PowerShell 5.1).
function Invoke-Program([string]$file, [string]$arguments) {
  $psi = New-Object System.Diagnostics.ProcessStartInfo
  $psi.FileName = $file
  $psi.Arguments = $arguments
  $psi.UseShellExecute = $false
  $proc = [System.Diagnostics.Process]::Start($psi)
  $proc.WaitForExit()
  return $proc.ExitCode
}

# PURGE_DESKTOP_DATA / -RemoveData as 'yes', 'no' or 'ask'.
function Get-PurgeChoice([bool]$removeData, [string]$envValue) {
  if ($removeData) { return 'yes' }
  $v = "$envValue".Trim()
  if ($v -eq '') { return 'ask' }
  if ($v -match '^(1|y|yes)$') { return 'yes' }
  return 'no'
}

# Processes whose executable is the given file, or lies under the given folder.
function Get-ProcessByPath([string]$exe, [string]$under) {
  @(Get-Process -ErrorAction SilentlyContinue | Where-Object {
      $path = $null
      try { $path = $_.Path } catch { }
      if (-not $path) { return $false }
      if ($exe) { return $path -ieq $exe }
      return $path.StartsWith($under, [StringComparison]::OrdinalIgnoreCase)
    })
}

function Uninstall-NanosandboxDesktop {
  # Scoped to this function (and what it calls), never the caller's session.
  $ErrorActionPreference = 'Stop'
  Set-StrictMode -Version Latest
  $ProgressPreference = 'SilentlyContinue'

  $nanosbHome = Join-Path $env:USERPROFILE '.nanosandbox'
  if ($env:NANOSANDBOX_HOME) { $nanosbHome = $env:NANOSANDBOX_HOME }
  if ($env:NANOSB_HOME) { $nanosbHome = $env:NANOSB_HOME }
  $desktopData = Join-Path $nanosbHome 'desktop'

  Write-Host 'Nanosandbox Desktop Uninstaller'
  Write-Host '==============================='

  $key = Get-UninstallKeyPath
  if (Test-Path -LiteralPath $key) {
    $entry = Get-ItemProperty -LiteralPath $key
    $exe = Get-AppExeFromEntry $entry
    $dir = Get-InstallDirFromEntry $entry
    $uninstaller = Get-UninstallerFromEntry $entry
    Write-Header "Removing Nanosandbox from $dir"
    if ($exe -and (Get-ProcessByPath $exe '')) {
      throw "Nanosandbox is running from $exe. Quit it, then run this again."
    }
    if (-not $uninstaller -or -not (Test-Path -LiteralPath $uninstaller -PathType Leaf)) {
      throw "The app's uninstaller is missing ('$uninstaller'). Remove Nanosandbox in Settings > Apps > Installed apps."
    }
    # `_?=<dir>` runs the NSIS uninstaller in place, so the wait covers it
    # (without it, it copies itself to %TEMP% and returns at once). It must be
    # the last argument, unquoted. The uninstaller then leaves itself and the
    # folder behind; both are removed below.
    $code = Invoke-Program $uninstaller "/S _?=$dir"
    if ($code -ne 0) { throw "The uninstaller failed (exit code $code)." }
    if (Test-Path -LiteralPath $key) { throw "The uninstaller finished, but its entry is still registered ($key)." }
    Remove-Item -Force -LiteralPath $uninstaller -ErrorAction SilentlyContinue
    if ((Test-Path -LiteralPath $dir) -and -not (Get-ChildItem -Force -LiteralPath $dir)) {
      Remove-Item -Force -LiteralPath $dir
    }
    if ($exe -and (Test-Path -LiteralPath $exe)) { throw "The uninstaller finished, but $exe is still there." }
    if (Test-Path -LiteralPath $dir) {
      Write-Warn "Removed the app, but $dir is not empty; left it in place (delete it by hand if nothing in it is yours)."
    } else {
      Write-Ok "Removed $dir"
    }
  } else {
    Write-Info 'No desktop app install found.'
  }

  # ---- App data ($NANOSB_HOME\desktop) ----
  if (Test-Path -LiteralPath $desktopData) {
    $choice = Get-PurgeChoice $RemoveData $env:PURGE_DESKTOP_DATA
    if ($choice -eq 'ask') {
      $choice = 'no'
      if ([Environment]::UserInteractive -and -not [Console]::IsInputRedirected) {
        $a = Read-Host "`n  Also remove the app data in $desktopData (its runtime copy, settings and secret store)? [y/N]"
        if ($a -match '^(y|yes)$') { $choice = 'yes' }
      }
    }
    if ($choice -ne 'yes') {
      Write-Info "Kept the app data in $desktopData (-RemoveData or PURGE_DESKTOP_DATA=1 removes it)."
    } elseif (Get-ProcessByPath '' (Join-Path $desktopData 'runtime\')) {
      # Its helper runs from the runtime copy in there: leave it while it runs.
      Write-Warn "The app's runtime is still running from $desktopData; kept the app data."
      Write-Info 'Stop its sandboxes and run this again with -RemoveData.'
    } else {
      Remove-Item -Recurse -Force -LiteralPath $desktopData
      Write-Ok "Removed $desktopData"
    }
  }

  Write-Host ''
  Write-Host 'Nanosandbox Desktop uninstalled.' -ForegroundColor Green
  Write-Host "  Shared data in $nanosbHome (sandboxes, images, volumes) and the CLI are kept."
  Write-Host ''
}

Uninstall-NanosandboxDesktop
