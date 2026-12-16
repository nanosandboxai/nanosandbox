<#
.SYNOPSIS
  Assemble the windows-amd64 release assets from built binaries and the
  pinned deps-windows-amd64.zip.

.DESCRIPTION
  Writes to -OutDir:

    nanosb-windows-amd64.zip (+ .sha256)
        The user install zip, in the layout install.ps1 and the winget
        manifest generator (nanosanbox-win install/) expect:
          bin\nanosb.exe  bin\nanosb-runtime.exe  bin\nanosb-win-setup.exe
          bin\krun.dll  bin\libkrunfw.dll  bin\libkrunfw.docker-netfilter
          bin\gvproxy.exe  bin\krun-init  bin\exec-agent
          install.ps1  uninstall.ps1  LICENSE  licenses\  BUILDINFO.txt
          SHA256SUMS   (every file above, paths with '/')
        install.ps1 verifies and installs the bin\ entries.

    nanosandbox-runtime-windows-amd64.zip (+ .sha256)
        The SDK runtime bundle that each SDK's ManagedRuntime downloads from
        releases/download/v<version>/ (built by
        scripts/sdk/build-runtime-bundle.ps1).

    install.ps1, uninstall.ps1
        The installer scripts as standalone release assets.

    checksums-windows-amd64.sha256
        sha256 of every asset above, in the `<hash>  ./<name>` form of the
        other platforms' checksums-<os>-<arch>.sha256.

  Run with PowerShell 7 (pwsh): its Compress-Archive writes '/' separators.

.EXAMPLE
  pwsh scripts/release/windows/package.ps1 -Version 0.3.0 -Nanosb target\release\nanosb.exe `
    -Runtime target\release\nanosb-runtime.exe -Setup win\target\release\nanosb-win-setup.exe `
    -ExecAgent exec-agent-x86_64 -DepsZip deps-windows-amd64.zip -InstallerDir win\install -OutDir dist `
    -PeCheck win\deps\check-pe-imports.ps1
#>
[CmdletBinding()]
param(
  [Parameter(Mandatory)] [string]$Version,
  [Parameter(Mandatory)] [string]$Nanosb,
  [Parameter(Mandatory)] [string]$Runtime,
  [Parameter(Mandatory)] [string]$Setup,
  [Parameter(Mandatory)] [string]$ExecAgent,
  [Parameter(Mandatory)] [string]$DepsZip,
  [Parameter(Mandatory)] [string]$InstallerDir,
  [Parameter(Mandatory)] [string]$OutDir,
  # nanosanbox-win deps/check-pe-imports.ps1: refuses a binary that needs the
  # Visual C++ Redistributable, which a clean Windows does not have.
  [Parameter(Mandatory)] [string]$PeCheck,
  # Recorded in BUILDINFO.txt.
  [string]$Commit = $env:GITHUB_SHA,
  [string]$DepsSource = ''
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
$ProgressPreference = 'SilentlyContinue'

$repo = Resolve-Path (Join-Path $PSScriptRoot '..\..\..')
foreach ($f in @($Nanosb, $Runtime, $Setup, $ExecAgent, $DepsZip, $PeCheck,
    (Join-Path $InstallerDir 'install.ps1'), (Join-Path $InstallerDir 'uninstall.ps1'))) {
  if (-not (Test-Path -LiteralPath $f -PathType Leaf)) { throw "missing $f" }
}

function Get-Sha([string]$p) { (Get-FileHash -Algorithm SHA256 -LiteralPath $p).Hash.ToLowerInvariant() }
# LF line endings, no BOM: `sha256sum -c` on Linux/macOS reads these files too.
function Write-Lines([string]$p, [string[]]$lines) {
  [IO.File]::WriteAllText($p, (($lines -join "`n") + "`n"), (New-Object Text.UTF8Encoding $false))
}

$work = Join-Path ([IO.Path]::GetTempPath()) "nanosb-package-$([guid]::NewGuid().ToString('N'))"
try {
  # ---- Unpack the deps zip and verify it against its own SHA256SUMS -----------
  $deps = Join-Path $work 'deps'
  Expand-Archive -LiteralPath $DepsZip -DestinationPath $deps
  foreach ($line in Get-Content (Join-Path $deps 'SHA256SUMS')) {
    if (-not $line.Trim()) { continue }
    $hash, $rel = $line -split '\s+', 2
    $p = Join-Path $deps ($rel -replace '/', '\')
    if ((Get-Sha $p) -ne $hash) { throw "deps zip: SHA-256 mismatch for $rel" }
  }
  $depsBin = Join-Path $deps 'bin'
  $depFiles = @('krun.dll', 'libkrunfw.dll', 'libkrunfw.docker-netfilter', 'gvproxy.exe', 'krun-init')
  foreach ($f in $depFiles) {
    if (-not (Test-Path -LiteralPath (Join-Path $depsBin $f) -PathType Leaf)) { throw "deps zip: bin\$f missing" }
  }

  # ---- User install zip ------------------------------------------------------
  $stage = Join-Path $work 'nanosb-windows-amd64'
  $bin = Join-Path $stage 'bin'
  New-Item -ItemType Directory -Force -Path $bin | Out-Null
  Copy-Item -LiteralPath $Nanosb -Destination (Join-Path $bin 'nanosb.exe')
  Copy-Item -LiteralPath $Runtime -Destination (Join-Path $bin 'nanosb-runtime.exe')
  Copy-Item -LiteralPath $Setup -Destination (Join-Path $bin 'nanosb-win-setup.exe')
  Copy-Item -LiteralPath $ExecAgent -Destination (Join-Path $bin 'exec-agent')
  foreach ($f in $depFiles) { Copy-Item -LiteralPath (Join-Path $depsBin $f) -Destination $bin }
  & $PeCheck -Path (Get-ChildItem -File -LiteralPath $bin).FullName
  Copy-Item -Recurse -LiteralPath (Join-Path $deps 'licenses') -Destination (Join-Path $stage 'licenses')
  Copy-Item -LiteralPath (Join-Path $repo 'LICENSE') -Destination (Join-Path $stage 'LICENSE')
  foreach ($s in 'install.ps1', 'uninstall.ps1') {
    Copy-Item -LiteralPath (Join-Path $InstallerDir $s) -Destination (Join-Path $stage $s)
  }
  $info = @(
    "nanosandbox $Version windows-amd64",
    "nanosandbox commit: $Commit",
    "deps-windows-amd64.zip: $(Get-Sha $DepsZip) $DepsSource"
  ) + @(Get-Content (Join-Path $deps 'BUILDINFO.txt'))
  Write-Lines (Join-Path $stage 'BUILDINFO.txt') $info

  $sums = Get-ChildItem -Recurse -File -LiteralPath $stage | Sort-Object FullName | ForEach-Object {
    $rel = $_.FullName.Substring($stage.Length + 1) -replace '\\', '/'
    '{0}  {1}' -f (Get-Sha $_.FullName), $rel
  }
  Write-Lines (Join-Path $stage 'SHA256SUMS') $sums

  New-Item -ItemType Directory -Force -Path $OutDir | Out-Null
  $OutDir = (Resolve-Path -LiteralPath $OutDir).Path
  $userZip = Join-Path $OutDir 'nanosb-windows-amd64.zip'
  Remove-Item -LiteralPath $userZip -Force -ErrorAction SilentlyContinue
  Compress-Archive -Path (Join-Path $stage '*') -DestinationPath $userZip
  Write-Lines "$userZip.sha256" @("$(Get-Sha $userZip)  nanosb-windows-amd64.zip")

  # ---- SDK runtime bundle ------------------------------------------------------
  & (Join-Path $repo 'scripts\sdk\build-runtime-bundle.ps1') -Version $Version `
    -Helper (Join-Path $bin 'nanosb-runtime.exe') -DepsDir $depsBin `
    -ExecAgent (Join-Path $bin 'exec-agent') -Out $OutDir | Write-Host

  # ---- Standalone installer scripts + per-platform checksums ---------------------
  foreach ($s in 'install.ps1', 'uninstall.ps1') {
    Copy-Item -LiteralPath (Join-Path $InstallerDir $s) -Destination (Join-Path $OutDir $s) -Force
  }
  $assets = 'nanosb-windows-amd64.zip', 'nanosandbox-runtime-windows-amd64.zip', 'install.ps1', 'uninstall.ps1'
  $lines = foreach ($a in $assets) { '{0}  ./{1}' -f (Get-Sha (Join-Path $OutDir $a)), $a }
  Write-Lines (Join-Path $OutDir 'checksums-windows-amd64.sha256') $lines

  Write-Host '=== SHA256SUMS (nanosb-windows-amd64.zip) ==='
  $sums | Write-Host
  Write-Host '=== checksums-windows-amd64.sha256 ==='
  $lines | Write-Host
} finally {
  Remove-Item -LiteralPath $work -Recurse -Force -ErrorAction SilentlyContinue
}
