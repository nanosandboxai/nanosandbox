<#
.SYNOPSIS
  Reproducible Windows build of libkrun 2.0 (WHP backend) for nanosandbox.

.DESCRIPTION
  Clones upstream libkrun at the pinned commit, applies the patches carried in
  deps/libkrun-patches (in name order), and builds krun.dll + krun.dll.lib with
  the C API (features blk,net,ffi) for x86_64-pc-windows-msvc, plus the patched
  guest init `krun-init` (x86_64 musl ELF, feature timesync). nanosb-win-vmm
  boots guests with this init instead of the one embedded by krun-init-blob:
  patches 0004 (exit code with a block root), 0005 (console reopened on the
  final /dev, so ttyname() works) and 0026 (waits for the console) live in it.

  The output is bit-for-bit reproducible: the MSVC linker runs with /Brepro
  (no timestamps) and source paths are remapped, so two builds in different
  directories produce the same SHA-256. Hashes and build inputs are written to
  <OutDir>\SHA256SUMS and <OutDir>\BUILDINFO.txt.

  Needs (no admin): git, Rust 1.100.1 with the x86_64-unknown-linux-musl target
  (libkrun embeds a musl guest init), LLVM (clang, ld.lld, libclang) at
  $LlvmDir, and the MSVC build tools (VS 2022 Build Tools).

.EXAMPLE
  powershell -ExecutionPolicy Bypass -File deps\build-libkrun.ps1 -OutDir C:\dev\out\libkrun
#>
[CmdletBinding()]
param(
  [string]$OutDir = (Join-Path $PSScriptRoot 'out\libkrun'),
  [string]$WorkDir = (Join-Path $env:TEMP 'nanosb-libkrun-build'),
  [string]$LlvmDir = 'C:\llvm',
  [string]$Toolchain = '1.100.1',
  # Source: upstream libkrun main at the pinned commit (also present in the
  # nanosandboxai/libkrun fork). Patches in deps/libkrun-patches are applied
  # on top unless -NoPatches is given (for a fork branch that already has them).
  [string]$Repo = 'https://github.com/containers/libkrun',
  [string]$Commit = 'f6f5811a91bb44015a4c46b02e529f06e55dc166',   # main, 2026-12-11
  [switch]$NoPatches
)
# 'Continue': Windows PowerShell 5.1 turns any native stderr line (git, rustup,
# cargo progress) into a terminating error under 'Stop'. Failures are caught
# through exit codes in Run and explicit throws.
$ErrorActionPreference = 'Continue'
Set-StrictMode -Version Latest

# Absolute paths: tools below run from other directories (Push-Location).
$OutDir = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($OutDir)
$WorkDir = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($WorkDir)

# ---- Pinned inputs ---------------------------------------------------------
$Features = 'blk,net,ffi'
$InitFeatures = 'timesync'
$Patches = @(if (-not $NoPatches) { Get-ChildItem -Path (Join-Path $PSScriptRoot 'libkrun-patches') -Filter '*.patch' | Sort-Object Name })

function Run([string]$exe, [string[]]$argv) {
  & $exe @argv
  if ($LASTEXITCODE -ne 0) { throw "$exe $($argv -join ' ') failed with exit code $LASTEXITCODE" }
}

# ---- Tools -------------------------------------------------------------------
foreach ($t in 'clang.exe', 'ld.lld.exe', 'libclang.dll') {
  if (-not (Test-Path (Join-Path $LlvmDir "bin\$t"))) { throw "LLVM tool missing: $LlvmDir\bin\$t" }
}
Run 'rustup' @('toolchain', 'install', $Toolchain, '--profile', 'minimal')
Run 'rustup' @('target', 'add', '--toolchain', $Toolchain, 'x86_64-unknown-linux-musl')

# ---- Source --------------------------------------------------------------------
$src = Join-Path $WorkDir 'libkrun'
if (Test-Path $src) { Remove-Item -Recurse -Force $src }
New-Item -ItemType Directory -Force -Path $WorkDir | Out-Null
# Fetch exactly the pinned commit (shallow), not a branch: the pin does not
# depend on which branches the source repository carries.
Run 'git' @('init', '--quiet', $src)
Run 'git' @('-C', $src, 'fetch', '--quiet', '--depth', '1', $Repo, $Commit)
Run 'git' @('-C', $src, '-c', 'advice.detachedHead=false', 'checkout', '--quiet', 'FETCH_HEAD')
$head = (& git -C $src rev-parse HEAD).Trim()
if ($head -ne $Commit) { throw "checkout mismatch: $head != $Commit" }
foreach ($p in $Patches) {
  Write-Host "applying $($p.Name)"
  Run 'git' @('-C', $src, 'apply', '--whitespace=nowarn', $p.FullName)
}

# ---- Build -------------------------------------------------------------------
$env:PATH = "$LlvmDir\bin;$env:PATH"
$env:LIBCLANG_PATH = "$LlvmDir\bin"
$env:CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER = 'clang'
$env:CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_RUSTFLAGS = '-C link-arg=-target -C link-arg=x86_64-linux-gnu -C link-arg=-fuse-ld=lld'
# Static C runtime: a clean Windows has no Visual C++ Redistributable
# (vcruntime140.dll); check-pe-imports.ps1 below enforces it.
# Reproducibility: no PE timestamps, no build paths in the binary.
$cargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $env:USERPROFILE '.cargo' }
$env:CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS = @(
  '-C target-feature=+crt-static',
  '-C link-arg=/Brepro',
  "--remap-path-prefix=$src=/libkrun",
  "--remap-path-prefix=$cargoHome=/cargo"
) -join ' '
$env:CARGO_TARGET_DIR = Join-Path $WorkDir 'target'
$env:SOURCE_DATE_EPOCH = '0'
Push-Location $src
try {
  $sw = [Diagnostics.Stopwatch]::StartNew()
  Run 'cargo' @("+$Toolchain", 'build', '--locked', '--release', '-p', 'libkrun', '--target', 'x86_64-pc-windows-msvc', '--features', $Features)
  # Guest init (patched by 0004, 0005 and 0026). Same flags as krun-init-blob's build.rs,
  # plus remapped paths so the ELF is reproducible. init-binary is a workspace
  # of its own and its path dependency ../common lies outside it, so cargo
  # would hash common's absolute path into the symbol names: the build would
  # depend on $WorkDir. Staging both crates under a generated workspace root
  # makes cargo hash the relative path instead. The lock file is unchanged.
  $initWs = Join-Path $WorkDir 'init-ws'
  if (Test-Path $initWs) { Remove-Item -Recurse -Force $initWs }
  New-Item -ItemType Directory -Force -Path $initWs | Out-Null
  Copy-Item -Recurse (Join-Path $src 'init\common') $initWs
  Copy-Item -Recurse (Join-Path $src 'init\init-binary') $initWs
  Copy-Item (Join-Path $src 'init\init-binary\Cargo.lock') $initWs
  [IO.File]::WriteAllText((Join-Path $initWs 'Cargo.toml'), "[workspace]`nmembers = [`"init-binary`"]`nresolver = `"3`"`n")
  $muslFlags = $env:CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_RUSTFLAGS
  $env:CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_RUSTFLAGS = @(
    $muslFlags,
    '-C link-arg=-Wl,-strip-debug',
    '-C link-arg=-Wl,--build-id=none',
    "--remap-path-prefix=$initWs=/libkrun/init",
    "--remap-path-prefix=$cargoHome=/cargo"
  ) -join ' '
  Run 'cargo' @("+$Toolchain", 'build', '--locked', '--release', '--manifest-path', (Join-Path $initWs 'Cargo.toml'), '-p', 'krun-init', '--target', 'x86_64-unknown-linux-musl', '--features', $InitFeatures)
  $env:CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_RUSTFLAGS = $muslFlags
  $sw.Stop()
} finally { Pop-Location }

# ---- Output --------------------------------------------------------------------
$rel = Join-Path $env:CARGO_TARGET_DIR 'x86_64-pc-windows-msvc\release'
New-Item -ItemType Directory -Force -Path $OutDir | Out-Null
Copy-Item (Join-Path $rel 'krun.dll') $OutDir -Force
Copy-Item (Join-Path $rel 'krun.dll.lib') $OutDir -Force
Copy-Item (Join-Path $src 'include\libkrun.h') $OutDir -Force
Copy-Item (Join-Path $env:CARGO_TARGET_DIR 'x86_64-unknown-linux-musl\release\krun-init') (Join-Path $OutDir 'krun-init') -Force
Copy-Item (Join-Path $src 'LICENSE') (Join-Path $OutDir 'LICENSE-libkrun.txt') -Force
# Fail hard if an output is missing (errors above are non-terminating).
foreach ($f in 'krun.dll', 'krun.dll.lib', 'libkrun.h', 'krun-init', 'LICENSE-libkrun.txt') {
  if (-not (Test-Path -PathType Leaf (Join-Path $OutDir $f))) { throw "missing output: $OutDir\$f" }
}
& (Join-Path $PSScriptRoot 'check-pe-imports.ps1') -Path (Join-Path $OutDir 'krun.dll')

$files = 'krun.dll', 'krun.dll.lib', 'libkrun.h', 'krun-init'
$sums = foreach ($f in $files) {
  '{0}  {1}' -f (Get-FileHash -Algorithm SHA256 (Join-Path $OutDir $f)).Hash.ToLower(), $f
}
Set-Content -Path (Join-Path $OutDir 'SHA256SUMS') -Value $sums -Encoding ascii
$rustc = (& rustup run $Toolchain rustc --version).Trim()
$info = @(
  "libkrun: $Repo @ $Commit",
  "features: $Features",
  "toolchain: $rustc",
  "target: x86_64-pc-windows-msvc",
  "init: init/init-binary, features $InitFeatures, target x86_64-unknown-linux-musl"
) + ($Patches | ForEach-Object { "patch: {0}  {1}" -f (Get-FileHash -Algorithm SHA256 $_.FullName).Hash.ToLower(), $_.Name }) + @(
  "build_seconds: $([int]$sw.Elapsed.TotalSeconds)"
)
Set-Content -Path (Join-Path $OutDir 'BUILDINFO.txt') -Value $info -Encoding ascii
$sums | Write-Host
