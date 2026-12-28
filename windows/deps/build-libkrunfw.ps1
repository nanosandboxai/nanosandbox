<#
.SYNOPSIS
  Build libkrunfw.dll (production `-windows` kernel, ABI 6) on Windows, as a
  normal user, inside a libkrun (WHP) Linux guest.

.DESCRIPTION
  Upstream builds the Windows DLL only by cross-compiling on Linux
  (`make OS=Windows`: kernel with config-libkrunfw-windows_x86_64, bundled
  into a MinGW DLL). This script runs that same build in a throwaway libkrun
  guest on this Windows machine, so no Linux host and no admin rights are
  needed:

    1. A sparse scratch disk (vdb) and a copy of the builder root disk (vda).
    2. The runner boots the guest with gvproxy networking and a virtio-fs share
       `out` = <OutDir>; libkrunfw/build-in-guest.sh runs inside it:
       Alpine chroot on vdb with the packages from libkrunfw/pins.env, then
       libkrunfw/build-dll.sh (pinned libkrunfw tag + libkrun/linux commit,
       patches from deps/libkrunfw/patches, `make OS=Windows`). The release
       workflow runs the same build-dll.sh in an alpine container.
    3. <OutDir> receives libkrunfw.dll, libkrunfw.docker-netfilter (the
       Docker netfilter marker), kernel.config, SHA256SUMS, make.log,
       libkrunfw.commit, kernel.commit.

  Pins live in libkrunfw/pins.env. The DLL is
  loaded by libkrun at run time with LoadLibrary("libkrunfw.dll") and is never
  linked (LGPL-2.1 boundary): ship it as a separate file next to the VMM exe.

  The runner is any libkrun launcher with the spike `boot.exe` command line
  (`spike/boot`); nanosb-win-vmm takes this role once it lands (W6).

.EXAMPLE
  powershell -ExecutionPolicy Bypass -File deps\build-libkrunfw.ps1 `
    -Runner C:\dev\spike\bin-prod\boot.exe -RootImage C:\dev\spike\img\rootfs.ext4 `
    -Gvproxy C:\dev\spike\dl\gvproxy-windows.exe -OutDir C:\dev\out\libkrunfw
#>
[CmdletBinding()]
param(
  [Parameter(Mandatory)] [string]$Runner,
  [Parameter(Mandatory)] [string]$RootImage,
  [Parameter(Mandatory)] [string]$Gvproxy,
  [string]$OutDir = (Join-Path $PSScriptRoot 'out\libkrunfw'),
  [string]$WorkDir = (Join-Path $env:TEMP 'nanosb-libkrunfw-build'),
  [int]$Vcpus = [Math]::Max(2, [Environment]::ProcessorCount),
  [int]$RamMiB = 6144,
  [long]$ScratchGiB = 12,
  [int]$TimeoutSec = 5400
)
# See build-libkrun.ps1: native stderr must not become terminating errors.
$ErrorActionPreference = 'Continue'
Set-StrictMode -Version Latest

# Absolute paths: tools below run from other directories (Push-Location).
$OutDir = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($OutDir)
$WorkDir = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($WorkDir)

foreach ($f in $Runner, $RootImage, $Gvproxy) {
  if (-not (Test-Path -PathType Leaf $f)) { throw "missing: $f" }
}
$script = Join-Path $PSScriptRoot 'libkrunfw\build-in-guest.sh'
$patchSrc = Join-Path $PSScriptRoot 'libkrunfw\patches'

# Fresh output and work directories.
foreach ($d in $OutDir, $WorkDir) {
  if (Test-Path $d) { Remove-Item -Recurse -Force $d }
  New-Item -ItemType Directory -Force -Path $d | Out-Null
}
$OutDir = (Resolve-Path $OutDir).Path
New-Item -ItemType Directory -Force -Path (Join-Path $OutDir 'patches') | Out-Null
Get-ChildItem -Path $patchSrc -Filter '*.patch' -ErrorAction SilentlyContinue |
  Copy-Item -Destination (Join-Path $OutDir 'patches')
# The guest reads the pins, the DLL build script and the Docker netfilter
# overlay scripts from the share.
foreach ($f in 'pins.env', 'build-dll.sh') {
  Copy-Item (Join-Path $PSScriptRoot "libkrunfw\$f") -Destination $OutDir
}
# One source for every system's kernel.
foreach ($f in 'enable-docker-netfilter.py', 'check-docker-netfilter-config.py',
               'write-netfilter-marker.sh') {
  Copy-Item (Join-Path $PSScriptRoot "..\..\runtime\scripts\ci\$f") -Destination $OutDir
}

# Scratch disk: sparse file, so only what the build writes takes space.
$scratch = Join-Path $WorkDir 'scratch.img'
New-Item -ItemType File -Path $scratch | Out-Null
& fsutil sparse setflag $scratch | Out-Null
$fs = [IO.File]::Open($scratch, 'Open', 'ReadWrite')
try { $fs.SetLength($ScratchGiB * 1GB) } finally { $fs.Dispose() }
$root = Join-Path $WorkDir 'root.ext4'
Copy-Item $RootImage $root

$log = Join-Path $OutDir 'guest.log'
$sw = [Diagnostics.Stopwatch]::StartNew()
& $Runner run --log error --vcpus $Vcpus --ram $RamMiB --root $root --data $scratch `
  --dir $WorkDir --timeout $TimeoutSec --gvproxy $Gvproxy --share "out=$OutDir" `
  --script-file $script *> $log
$runnerExit = $LASTEXITCODE
$sw.Stop()
Remove-Item -Force $scratch, $root -ErrorAction SilentlyContinue

$ok = (Select-String -Path $log -SimpleMatch 'SPIKE_OK' -Quiet) -and
      (Test-Path (Join-Path $OutDir 'libkrunfw.dll'))
if (-not $ok) {
  Get-Content $log -Tail 40 | Write-Host
  throw "libkrunfw build failed (runner exit $runnerExit); see $log and $OutDir\make.log"
}
# SHA256SUMS is written in the guest; check it from the host side too.
foreach ($line in Get-Content (Join-Path $OutDir 'SHA256SUMS')) {
  $hash, $name = $line -split '\s+', 2
  $actual = (Get-FileHash -Algorithm SHA256 (Join-Path $OutDir $name)).Hash.ToLower()
  if ($actual -ne $hash) { throw "SHA-256 mismatch for ${name}: $actual != $hash" }
}
Add-Content -Path (Join-Path $OutDir 'BUILDINFO.txt') -Encoding ascii -Value @(
  "libkrunfw: $((Get-Content (Join-Path $OutDir 'libkrunfw.commit')).Trim())",
  "kernel: libkrun/linux @ $((Get-Content (Join-Path $OutDir 'kernel.commit')).Trim())",
  "builder_seconds: $([int]$sw.Elapsed.TotalSeconds)"
)
Get-Content (Join-Path $OutDir 'SHA256SUMS') | Write-Host
