<#
.SYNOPSIS
  Assemble deps-windows-amd64.zip from the outputs of build-libkrun.ps1,
  build-libkrunfw.ps1 (or build-dll.sh) and build-gvproxy.ps1.

.DESCRIPTION
  -In holds the three build outputs as directories `windows\libkrun`,
  `windows\gvproxy` and `libkrunfw` (the layout of the release workflow's
  downloaded artifacts). Writes to -OutDir:
    deps-windows-amd64.zip         bin\ krun.dll libkrunfw.dll libkrunfw.docker-netfilter
                                        gvproxy.exe krun-init
                                   lib\ krun.dll.lib   include\ libkrun.h
                                   licenses\   BUILDINFO.txt   SHA256SUMS
    deps-windows-amd64.zip.sha256
    linux-<branch>.tar.gz          kernel source built into libkrunfw.dll (GPL-2.0)
    RELEASE_NOTES.md               contents with SHA-256 and pinned inputs
#>
[CmdletBinding()]
param(
  [Parameter(Mandatory)] [string]$In,
  [Parameter(Mandatory)] [string]$OutDir,
  [string]$Version = 'dev'
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

$lk = Join-Path $In 'windows\libkrun'
$gv = Join-Path $In 'windows\gvproxy'
$kf = Join-Path $In 'libkrunfw'
$stage = Join-Path ([IO.Path]::GetTempPath()) "nanosb-deps-$([guid]::NewGuid())"
$files = [ordered]@{
  'bin\krun.dll'                               = "$lk\krun.dll"
  'bin\libkrunfw.dll'                          = "$kf\libkrunfw.dll"
  'bin\libkrunfw.docker-netfilter'             = "$kf\libkrunfw.docker-netfilter"
  'bin\gvproxy.exe'                            = "$gv\gvproxy.exe"
  'bin\krun-init'                              = "$lk\krun-init"
  'lib\krun.dll.lib'                           = "$lk\krun.dll.lib"
  'include\libkrun.h'                          = "$lk\libkrun.h"
  'licenses\LICENSE-libkrun.txt'               = "$lk\LICENSE-libkrun.txt"
  'licenses\LICENSE-gvproxy.txt'               = "$gv\LICENSE-gvproxy.txt"
  'licenses\LICENSE-libkrunfw-LGPL-2.1.txt'    = "$kf\LICENSE-libkrunfw-LGPL-2.1.txt"
  'licenses\LICENSE-linux-GPL-2.0.txt'         = "$kf\LICENSE-linux-GPL-2.0.txt"
  'licenses\kernel.config'                     = "$kf\kernel.config"
}
try {
  foreach ($rel in $files.Keys) {
    $dst = Join-Path $stage $rel
    New-Item -ItemType Directory -Force -Path (Split-Path $dst) | Out-Null
    Copy-Item -LiteralPath $files[$rel] -Destination $dst
  }
  # Every binary must start on a clean Windows (no Visual C++ Redistributable).
  & (Join-Path $PSScriptRoot 'check-pe-imports.ps1') -Path (Get-ChildItem -File (Join-Path $stage 'bin')).FullName
  $kernelTar = Get-ChildItem -Path $kf -Filter 'linux-*.tar.gz' | Select-Object -First 1
  if (-not $kernelTar) { throw "kernel source tarball missing in $kf" }
  $kfCommit = (Get-Content "$kf\libkrunfw.commit").Trim()
  $kCommit = (Get-Content "$kf\kernel.commit").Trim()
  $info = @(Get-Content "$lk\BUILDINFO.txt") + @(Get-Content "$gv\BUILDINFO.txt") + @(
    "libkrunfw: https://github.com/containers/libkrunfw @ $kfCommit (make OS=Windows)",
    "kernel: https://github.com/libkrun/linux @ $kCommit (source: $($kernelTar.Name))"
  )
  Set-Content -Path (Join-Path $stage 'BUILDINFO.txt') -Value $info -Encoding ascii
  $sums = foreach ($rel in $files.Keys) {
    '{0}  {1}' -f (Get-FileHash -Algorithm SHA256 (Join-Path $stage $rel)).Hash.ToLower(), ($rel -replace '\\', '/')
  }
  Set-Content -Path (Join-Path $stage 'SHA256SUMS') -Value $sums -Encoding ascii

  New-Item -ItemType Directory -Force -Path $OutDir | Out-Null
  $zip = Join-Path $OutDir 'deps-windows-amd64.zip'
  if (Test-Path $zip) { Remove-Item $zip }
  Compress-Archive -Path (Join-Path $stage '*') -DestinationPath $zip
  $zipSum = '{0}  deps-windows-amd64.zip' -f (Get-FileHash -Algorithm SHA256 $zip).Hash.ToLower()
  Set-Content -Path "$zip.sha256" -Value $zipSum -Encoding ascii
  Copy-Item $kernelTar.FullName $OutDir
  $tarSum = '{0}  {1}' -f (Get-FileHash -Algorithm SHA256 $kernelTar.FullName).Hash.ToLower(), $kernelTar.Name

  $gplNote = "``libkrunfw.dll`` is loaded by libkrun at run time (``LoadLibrary``) and is not linked; it is LGPL-2.1 (wrapper) and GPL-2.0 (kernel). The exact kernel source it contains is attached as ``$($kernelTar.Name)``."
  $notes = @(
    "# Windows dependencies $Version",
    '',
    'Native dependencies of the nanosandbox Windows backend (Windows 11 x64, WHP), built from pinned sources by `.github/workflows/release-deps.yml`.',
    '',
    '## Assets',
    '',
    '```', $zipSum, $tarSum, '```',
    '',
    '## Contents of `deps-windows-amd64.zip`',
    '',
    '```'
  ) + $sums + @(
    '```',
    '',
    $gplNote,
    '',
    '## Pinned inputs',
    '',
    '```'
  ) + $info + @('```')
  # UTF-8 without BOM on both Windows PowerShell 5.1 and pwsh.
  [IO.File]::WriteAllLines((Join-Path (Resolve-Path $OutDir) 'RELEASE_NOTES.md'), [string[]]$notes, (New-Object Text.UTF8Encoding $false))
  $sums + @($zipSum, $tarSum) | Write-Host
} finally {
  if (Test-Path $stage) { Remove-Item -Recurse -Force $stage }
}
