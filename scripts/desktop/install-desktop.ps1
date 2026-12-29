<#
.SYNOPSIS
  Nanosandbox Desktop installer for Windows 11 x64 (per user, no admin).

.DESCRIPTION
  The Windows counterpart of install-desktop.sh. Downloads
  nanosandbox-desktop-windows-amd64-setup.exe from a GitHub release, checks
  its SHA-256 against the release's checksums-desktop.sha256 (a mismatch or a
  missing entry stops it before anything runs), then runs the NSIS installer
  silently (/S) and waits for it. The installer is per user: it installs into
  %LOCALAPPDATA%\Nanosandbox and registers under HKCU; no administrator
  rights are needed. The installed app is found through its HKCU uninstall
  entry, not guessed.

  Invoke-WebRequest writes no Mark-of-the-Web (Zone.Identifier), so the
  unsigned installer starts without the SmartScreen "Windows protected your
  PC" prompt that a browser download gets.

  The app installs its own runtime into $NANOSB_HOME\desktop\runtime\<version>\
  on first launch. This installer never writes into $NANOSB_HOME and never
  touches the CLI's files ($NANOSB_HOME\bin).

  If the Windows Hypervisor Platform feature is off, it says so with the
  command that turns it on and offers to run it in a separate elevated window
  (as install.ps1 does); it never elevates without asking.

.EXAMPLE
  powershell -ExecutionPolicy Bypass -c "irm https://github.com/nanosandboxai/nanosandbox/releases/latest/download/install-desktop.ps1 | iex"

.EXAMPLE
  powershell -ExecutionPolicy Bypass -File install-desktop.ps1 -Version 0.4.0

.NOTES
  Environment variables (each also a parameter):
    NANOSB_VERSION            -Version     release to install, with or without a
                                           leading v (default: the latest product
                                           release; other releases are skipped)
    RELEASE_REPO              -Repo        GitHub repository
                                           (default: nanosandboxai/nanosandbox)
    NANOSB_DESKTOP_ASSET      -Asset       a local setup.exe used instead of
                                           downloading (local builds, tests)
    NANOSB_DESKTOP_CHECKSUMS  -Checksums   a local checksums-desktop.sha256 used
                                           instead of downloading
    NANOSB_DESKTOP_SKIP_VERIFY=1 -SkipVerify  skip the SHA-256 check; only with
                                           NANOSB_DESKTOP_ASSET (a local build)
    NANOSB_DESKTOP_ENABLE_WHP -EnableHypervisorPlatform  Ask (default) or No:
                                           the Windows Hypervisor Platform prompt
                                           (No never asks; there is no Yes, so
                                           nothing elevates without a person)
    NANOSB_DESKTOP_ARCH / NANOSB_DESKTOP_WINBUILD  TEST-ONLY overrides of the
                                           processor architecture (AMD64, ARM64)
                                           and the Windows build number
  Ask asks only in an interactive console; declining the administrator
  prompt leaves the install in place and prints the command.

  Failures throw: `powershell -File` / `-c` then exits with code 1.
#>
[CmdletBinding()]
param(
  [string]$Version = $env:NANOSB_VERSION,
  [string]$Repo = $env:RELEASE_REPO,
  [string]$Asset = $env:NANOSB_DESKTOP_ASSET,
  [string]$Checksums = $env:NANOSB_DESKTOP_CHECKSUMS,
  [switch]$SkipVerify,
  # Ask (default) or No; NANOSB_DESKTOP_ENABLE_WHP sets it under `irm | iex`.
  [string]$EnableHypervisorPlatform = $env:NANOSB_DESKTOP_ENABLE_WHP
)
# Nothing else runs at the top level: under `irm | iex` this script runs in
# the caller's own scope, so the preferences and strict mode are set inside
# Install-NanosandboxDesktop, where they end with it.

# ---- Helpers (the pure ones are unit-tested: test/desktop-installer.Tests.ps1) --

function Write-Info([string]$m) { Write-Host "  $m" }
function Write-Ok([string]$m) { Write-Host "  [OK] $m" -ForegroundColor Green }
function Write-Warn([string]$m) { Write-Host "  [WARN] $m" -ForegroundColor Yellow }
function Write-Header([string]$m) { Write-Host ''; Write-Host "==> $m" -ForegroundColor Blue }

# Tauri's NSIS template registers the app under ...\Uninstall\<productName>.
function Get-UninstallKeyPath { 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\Nanosandbox' }

# The version as a tag: '' / 'latest' -> 'latest', '0.4.0' / 'v0.4.0' -> 'v0.4.0'.
function ConvertTo-ReleaseTag([string]$v) {
  $v = "$v".Trim()
  if ($v -eq '' -or $v -eq 'latest') { return 'latest' }
  return 'v' + $v.TrimStart('v')
}

function Get-ReleaseAssetUrl([string]$repo, [string]$tag, [string]$name) {
  return "https://github.com/$repo/releases/download/$tag/$name"
}

# The newest product release (a tag of v and a digit) from tags listed newest
# first: sdk-v*, windows-deps-v* and desktop-stable share the repository.
# '' when there is none.
function Select-ProductTag([string[]]$tags) {
  foreach ($t in @($tags)) {
    if ($t -match '^v[0-9]') { return $t }
  }
  return ''
}

# Expected sha256 (lower case) of <name> in sha256sum-format lines
# ("<hash>  ./<name>", "<hash>  <name>" or "<hash> *<name>"); '' when absent.
function Get-ExpectedSha256([string[]]$lines, [string]$name) {
  foreach ($line in @($lines)) {
    $l = "$line".Trim()
    if (-not $l) { continue }
    $parts = $l -split '\s+', 2
    if ($parts.Count -lt 2) { continue }
    $f = $parts[1].TrimStart('*')
    if ($f.StartsWith('./')) { $f = $f.Substring(2) }
    if ($f -eq $name) { return $parts[0].ToLowerInvariant() }
  }
  return ''
}

# Why this machine cannot run the app, or '' when it can.
function Get-PlatformProblem([bool]$onWindows, [string]$arch, [int]$build) {
  if (-not $onWindows) { return 'This installer is for Windows; on macOS and Linux use install-desktop.sh.' }
  switch ("$arch".ToUpperInvariant()) {
    'AMD64' { }
    'ARM64' { return 'The desktop app is not available for Windows on Arm64 yet; it needs an x64 (AMD64) processor.' }
    default { return "The desktop app is not available for Windows on $arch; it needs an x64 (AMD64) processor." }
  }
  if ($build -lt 22000) {
    return "The desktop app needs Windows 11 (build 22000 or later); this is build $build."
  }
  return ''
}

# The app's install folder from its uninstall entry: InstallLocation, else the
# folder of UninstallString ("<dir>\uninstall.exe", quoted). '' when neither.
function Get-InstallDirFromEntry($entry) {
  $props = $entry.PSObject.Properties
  if ($props['InstallLocation'] -and $entry.InstallLocation) {
    return $entry.InstallLocation.Trim().Trim('"').TrimEnd('\')
  }
  $u = Get-UninstallerFromEntry $entry
  if ($u) { return Split-Path -Parent $u }
  return ''
}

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

# The installed app's exe: DisplayIcon ("<dir>\<exe>.exe", maybe quoted or
# with ",0"), else <install folder>\nanosb-desktop.exe. '' when unknown.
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

function Get-UninstallEntry {
  $key = Get-UninstallKeyPath
  if (Test-Path -LiteralPath $key) { return Get-ItemProperty -LiteralPath $key }
  return $null
}

# Processes running the given exe (matched by full path).
function Get-AppProcess([string]$exe) {
  $name = [IO.Path]::GetFileNameWithoutExtension($exe)
  @(Get-Process -Name $name -ErrorAction SilentlyContinue | Where-Object {
      $path = $null
      try { $path = $_.Path } catch { }
      $path -and ($path -ieq $exe)
    })
}

function Get-NativeArch {
  if ($env:NANOSB_DESKTOP_ARCH) { return $env:NANOSB_DESKTOP_ARCH }
  # The machine's own architecture, also from an x64 PowerShell emulated on
  # Arm64 (where $env:PROCESSOR_ARCHITECTURE says AMD64).
  try {
    $a = (Get-ItemProperty -LiteralPath 'HKLM:\SYSTEM\CurrentControlSet\Control\Session Manager\Environment' -Name PROCESSOR_ARCHITECTURE).PROCESSOR_ARCHITECTURE
    if ($a) { return $a }
  } catch { }
  if ($env:PROCESSOR_ARCHITEW6432) { return $env:PROCESSOR_ARCHITEW6432 }
  return "$env:PROCESSOR_ARCHITECTURE"
}

function Get-WindowsBuild {
  if ($env:NANOSB_DESKTOP_WINBUILD) { return [int]$env:NANOSB_DESKTOP_WINBUILD }
  return [Environment]::OSVersion.Version.Build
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

# With .NET: Windows PowerShell 5.1 has Get-FileHash in a module, which it can't
# load when a program that runs in PowerShell 7 started it (PSModulePath).
function Get-Sha256([string]$path) {
  $sha = [Security.Cryptography.SHA256]::Create()
  $file = [IO.File]::OpenRead($path)
  try {
    return [BitConverter]::ToString($sha.ComputeHash($file)).Replace('-', '').ToLowerInvariant()
  } finally {
    $file.Dispose()
    $sha.Dispose()
  }
}

function Enable-Tls12 {
  # Windows PowerShell 5.1 may default to TLS 1.0; GitHub needs TLS 1.2.
  [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12
}

# The HTTP status of a failed Invoke-WebRequest (Windows PowerShell 5.1:
# WebException; PowerShell 7: HttpResponseException), else 0.
function Get-HttpStatus($err) {
  try {
    $r = $err.Exception.Response
    if ($r) { return [int]$r.StatusCode }
  } catch { }
  return 0
}

# Downloads a file. A connection that drops with no HTTP status is tried once
# more; an HTTP error (404, 403, ...) is not.
function Save-Url([string]$url, [string]$out) {
  Enable-Tls12
  try {
    Invoke-WebRequest -UseBasicParsing -Uri $url -OutFile $out
  } catch {
    if ((Get-HttpStatus $_) -ne 0) { throw }
    Write-Warn "The download was interrupted ($($_.Exception.Message)); trying once more."
    Invoke-WebRequest -UseBasicParsing -Uri $url -OutFile $out
  }
}

# The names of a release's assets from the GitHub API. Known is $false when
# the API can't be read (rate limit, proxy, offline): that says nothing about
# the release.
function Get-ReleaseAssetList([string]$repo, [string]$tag) {
  Enable-Tls12
  try {
    $r = Invoke-RestMethod -UseBasicParsing -TimeoutSec 15 -Headers @{ Accept = 'application/vnd.github+json' } `
      -Uri "https://api.github.com/repos/$repo/releases/tags/$tag"
    if (-not $r.PSObject.Properties['assets']) { return @{ Known = $false; Names = @() } }
    return @{ Known = $true; Names = @($r.assets | ForEach-Object { $_.name }) }
  } catch {
    return @{ Known = $false; Names = @() }
  }
}

# The first wanted asset a release doesn't have; '' when it has them all or
# its asset list is not known (the download then decides).
function Get-MissingAsset([bool]$known, [string[]]$names, [string[]]$wanted) {
  if (-not $known) { return '' }
  foreach ($w in @($wanted)) {
    if (@($names) -notcontains $w) { return $w }
  }
  return ''
}

function Get-MissingAssetMessage([string]$repo, [string]$tag, [string]$name) {
  return "Release $tag has no $name; this release may have no Windows installer. " +
    "Pick a release that lists it (https://github.com/$repo/releases) and set `$env:NANOSB_VERSION = '<version>'."
}

function Resolve-LatestTag([string]$repo) {
  Enable-Tls12
  $h = @{ Accept = 'application/vnd.github+json' }
  try {
    $r = Invoke-RestMethod -UseBasicParsing -Headers $h -Uri "https://api.github.com/repos/$repo/releases/latest"
    $t = Select-ProductTag @($r.tag_name)
    if ($t) { return $t }
  } catch { }
  try {
    $list = Invoke-RestMethod -UseBasicParsing -Headers $h -Uri "https://api.github.com/repos/$repo/releases"
    return Select-ProductTag @($list | ForEach-Object { $_.tag_name })
  } catch { return '' }
}

# Win32_OptionalFeature InstallState: 1 enabled, 2 disabled, 3 absent;
# $null when it can't be read. Unlike Get-WindowsOptionalFeature it needs no admin.
function Get-HypervisorPlatformState {
  try {
    $f = Get-CimInstance -ClassName Win32_OptionalFeature -Filter "Name='HypervisorPlatform'" -ErrorAction Stop
    if ($f) { return [int]$f.InstallState }
    return 3
  } catch { return $null }
}

# ---- Main --------------------------------------------------------------------

function Install-NanosandboxDesktop {
  # Scoped to this function (and what it calls), never the caller's session.
  $ErrorActionPreference = 'Stop'
  Set-StrictMode -Version Latest
  $ProgressPreference = 'SilentlyContinue'

  $whp = if ($EnableHypervisorPlatform) { $EnableHypervisorPlatform } else { 'Ask' }
  # No 'Yes': elevating needs a person at the console to answer the prompt
  # (unattended it would elevate silently or wait on an unseen UAC prompt).
  if (@('Ask', 'No') -notcontains $whp) {
    throw "-EnableHypervisorPlatform / NANOSB_DESKTOP_ENABLE_WHP must be Ask or No (got: $whp)."
  }
  $setupAsset = 'nanosandbox-desktop-windows-amd64-setup.exe'
  $checksumsAsset = 'checksums-desktop.sha256'
  $repoName = if ($Repo) { $Repo } else { 'nanosandboxai/nanosandbox' }
  $skip = $SkipVerify -or ($env:NANOSB_DESKTOP_SKIP_VERIFY -eq '1')

  Write-Host 'Nanosandbox Desktop Installer'
  Write-Host '============================='
  $onWindows = [Environment]::OSVersion.Platform -eq [PlatformID]::Win32NT
  $arch = ''
  $build = 0
  if ($onWindows) {
    $arch = Get-NativeArch
    $build = Get-WindowsBuild
    Write-Info "Platform: Windows build $build, $arch"
  }
  $problem = Get-PlatformProblem $onWindows $arch $build
  if ($problem) { throw $problem }

  if ($skip -and -not $Asset) {
    throw 'NANOSB_DESKTOP_SKIP_VERIFY=1 (-SkipVerify) is only allowed with NANOSB_DESKTOP_ASSET (-Asset, a local build).'
  }

  # Refuse while the installed copy runs: the silent installer would close it.
  $entry = Get-UninstallEntry
  if ($entry) {
    $old = Get-AppExeFromEntry $entry
    if ($old -and (Get-AppProcess $old)) {
      throw 'Nanosandbox is running. Quit it, then run this installer again.'
    }
  }

  $tag = ''
  $work = Join-Path ([IO.Path]::GetTempPath()) "nanosb-desktop-$([guid]::NewGuid().ToString('N'))"
  New-Item -ItemType Directory -Force -Path $work | Out-Null
  try {
    Write-Header "Downloading $setupAsset"
    $setup = Join-Path $work $setupAsset
    if ($Asset) {
      if (-not (Test-Path -LiteralPath $Asset -PathType Leaf)) { throw "NANOSB_DESKTOP_ASSET not found: $Asset" }
      Write-Info "Using local file: $Asset"
      Copy-Item -LiteralPath $Asset -Destination $setup
    } else {
      $tag = ConvertTo-ReleaseTag $Version
      if ($tag -eq 'latest') {
        $tag = Resolve-LatestTag $repoName
        if (-not $tag) { throw "Could not resolve the latest release of $repoName; set NANOSB_VERSION." }
        Write-Info "Resolved latest -> $tag"
      } else {
        Write-Info "Version: $tag"
      }
      # Ask the release what it has first: Windows PowerShell 5.1 can report a
      # missing asset as a dropped connection instead of a 404.
      $wanted = @($setupAsset)
      if (-not $Checksums) { $wanted += $checksumsAsset }
      $assets = Get-ReleaseAssetList $repoName $tag
      $missing = Get-MissingAsset $assets.Known $assets.Names $wanted
      if ($missing) { throw (Get-MissingAssetMessage $repoName $tag $missing) }
      try { Save-Url (Get-ReleaseAssetUrl $repoName $tag $setupAsset) $setup }
      catch {
        if ((Get-HttpStatus $_) -eq 404) { throw (Get-MissingAssetMessage $repoName $tag $setupAsset) }
        throw "Could not download $setupAsset from release ${tag}: $($_.Exception.Message)"
      }
    }

    if ($skip) {
      Write-Warn "NANOSB_DESKTOP_SKIP_VERIFY=1: the checksum of $Asset is NOT verified."
    } else {
      $sums = Join-Path $work $checksumsAsset
      if ($Checksums) {
        if (-not (Test-Path -LiteralPath $Checksums -PathType Leaf)) { throw "NANOSB_DESKTOP_CHECKSUMS not found: $Checksums" }
        Copy-Item -LiteralPath $Checksums -Destination $sums
      } elseif ($Asset) {
        throw 'NANOSB_DESKTOP_ASSET needs NANOSB_DESKTOP_CHECKSUMS (or NANOSB_DESKTOP_SKIP_VERIFY=1 for a local build).'
      } else {
        try { Save-Url (Get-ReleaseAssetUrl $repoName $tag $checksumsAsset) $sums }
        catch {
          if ((Get-HttpStatus $_) -eq 404) { throw (Get-MissingAssetMessage $repoName $tag $checksumsAsset) }
          throw "Could not download $checksumsAsset from release ${tag} ($($_.Exception.Message)); refusing to install unverified files."
        }
      }
      $want = Get-ExpectedSha256 @(Get-Content -LiteralPath $sums) $setupAsset
      if (-not $want) { throw "$checksumsAsset has no entry for $setupAsset; refusing to install it." }
      $got = Get-Sha256 $setup
      if ($got -ne $want) { throw "Checksum mismatch for $setupAsset (expected $want, got $got); refusing to install it." }
      Write-Ok "Checksum verified: $setupAsset"
    }
    # A local file downloaded in a browser carries the Mark-of-the-Web, and
    # SmartScreen would stop the unsigned installer. It was just verified, or,
    # with -SkipVerify, it is the local build the caller named.
    Unblock-File -LiteralPath $setup

    Write-Header 'Installing Nanosandbox (per user, no admin)'
    $code = Invoke-Program $setup '/S'
    if ($code -ne 0) { throw "The installer failed (exit code $code)." }
  } finally {
    Remove-Item -Recurse -Force -LiteralPath $work -ErrorAction SilentlyContinue
  }

  $entry = Get-UninstallEntry
  if (-not $entry) { throw "The installer finished, but registered no uninstall entry ($(Get-UninstallKeyPath))." }
  $exe = Get-AppExeFromEntry $entry
  if (-not $exe -or -not (Test-Path -LiteralPath $exe -PathType Leaf)) {
    throw "The installer finished, but the app is not where its uninstall entry says: '$exe'."
  }
  $ver = ''
  if ($entry.PSObject.Properties['DisplayVersion']) { $ver = " (version $($entry.DisplayVersion))" }
  Write-Ok "Installed $exe$ver"

  Write-Header 'Checking the Windows Hypervisor Platform'
  $enableCmd = 'Enable-WindowsOptionalFeature -Online -FeatureName HypervisorPlatform -All'
  $state = Get-HypervisorPlatformState
  if ($state -eq 1) {
    Write-Ok 'The Windows Hypervisor Platform is enabled.'
  } elseif ($null -eq $state) {
    Write-Warn 'Could not read the Windows Hypervisor Platform feature; the app checks it on first launch.'
  } else {
    Write-Warn 'The Windows Hypervisor Platform feature is not enabled; sandboxes cannot start without it.'
    Write-Info 'Turn it on in PowerShell as administrator, then restart Windows:'
    Write-Info "  $enableCmd"
    $go = $false
    if ($whp -eq 'Ask' -and [Environment]::UserInteractive -and -not [Console]::IsInputRedirected) {
      $go = (Read-Host '  Enable it now? An administrator prompt opens, then Windows must restart. [y/N]') -match '^(y|yes)$'
    }
    if ($go) {
      # The app is installed either way: a declined or failed administrator
      # prompt is a warning, never a failed install.
      try {
        $psi = New-Object System.Diagnostics.ProcessStartInfo
        $psi.FileName = 'powershell.exe'
        $psi.Arguments = "-NoProfile -Command $enableCmd -NoRestart"
        $psi.Verb = 'RunAs'
        $psi.UseShellExecute = $true
        $proc = [System.Diagnostics.Process]::Start($psi)
        $proc.WaitForExit()
        if ($proc.ExitCode -eq 0) {
          Write-Ok 'Windows Hypervisor Platform enabled. Restart Windows before you start sandboxes.'
        } else {
          Write-Warn "Enabling it failed (exit $($proc.ExitCode)); run as administrator: $enableCmd"
        }
      } catch {
        Write-Warn "The administrator prompt was declined or failed ($($_.Exception.Message)); run as administrator: $enableCmd"
      }
    }
  }

  Write-Host ''
  Write-Host 'Nanosandbox Desktop installed.' -ForegroundColor Green
  Write-Host ''
  Write-Host "  App: $exe"
  Write-Host ''
  Write-Host '  Open it:  Start menu > Nanosandbox, or in PowerShell:'
  Write-Host "            & `"$exe`""
  Write-Host ''
  Write-Host '  On first launch the app checks this computer and installs its runtime'
  Write-Host '  (into $NANOSB_HOME\desktop, default %USERPROFILE%\.nanosandbox\desktop).'
  # The installed version's own release: releases/latest can be an sdk-v* one.
  $uninstallTag = $tag
  if (-not $uninstallTag -and $entry.PSObject.Properties['DisplayVersion'] -and $entry.DisplayVersion) {
    $uninstallTag = ConvertTo-ReleaseTag $entry.DisplayVersion
  }
  $uninstallUrl = "https://github.com/$repoName/releases/latest/download/uninstall-desktop.ps1"
  if ($uninstallTag) { $uninstallUrl = Get-ReleaseAssetUrl $repoName $uninstallTag 'uninstall-desktop.ps1' }
  Write-Host "  Uninstall: powershell -ExecutionPolicy Bypass -c `"irm $uninstallUrl | iex`""
  Write-Host ''
}

Install-NanosandboxDesktop
