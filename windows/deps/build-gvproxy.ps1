<#
.SYNOPSIS
  Reproducible build of gvproxy.exe (gvisor-tap-vsock) for windows/amd64.

.DESCRIPTION
  Fetches gvisor-tap-vsock at the pinned tag (commit checked), applies the
  patches carried in deps/gvproxy-patches (in name order), downloads the
  pinned Go toolchain from go.dev into the work directory (SHA-256 checked; no
  admin, nothing installed system-wide), and builds ./cmd/gvproxy exactly as
  upstream's `make gvproxy-windows` target does (`-H=windowsgui`, so the
  runtime can start it in the background without a console window), plus
  -trimpath and an empty build id so the output is bit-for-bit reproducible.

  Output: <OutDir>\gvproxy.exe, SHA256SUMS, BUILDINFO.txt.

.EXAMPLE
  powershell -ExecutionPolicy Bypass -File deps\build-gvproxy.ps1 -OutDir C:\dev\out\gvproxy
#>
[CmdletBinding()]
param(
  [string]$OutDir = (Join-Path $PSScriptRoot 'out\gvproxy'),
  [string]$WorkDir = (Join-Path $env:TEMP 'nanosb-gvproxy-build')
)
# See build-libkrun.ps1: native stderr must not become terminating errors.
$ErrorActionPreference = 'Continue'
Set-StrictMode -Version Latest
$ProgressPreference = 'SilentlyContinue'

# Absolute paths: tools below run from other directories (Push-Location).
$OutDir = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($OutDir)
$WorkDir = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($WorkDir)

# ---- Pinned inputs ---------------------------------------------------------
$Repo   = 'https://github.com/containers/gvisor-tap-vsock'
$Tag    = 'v0.9.1'
$Commit = 'e161590892af8049457a588201bead5788f604fc'
$GoVersion = 'go1.26.12'
$GoSha256  = '9c7ccefaccc9865cc5493fb02f6eddc053d45acbc6e86f30ab6c400613d7fcf4'   # go1.26.12.windows-amd64.zip
# 0001: outbound allow/deny lists and zones-only DNS (network scopes).
$Patches = @(Get-ChildItem -Path (Join-Path $PSScriptRoot 'gvproxy-patches') -Filter '*.patch' | Sort-Object Name)

function Run([string]$exe, [string[]]$argv) {
  & $exe @argv
  if ($LASTEXITCODE -ne 0) { throw "$exe $($argv -join ' ') failed with exit code $LASTEXITCODE" }
}

New-Item -ItemType Directory -Force -Path $WorkDir, $OutDir | Out-Null

# ---- Go toolchain ------------------------------------------------------------
$goRoot = Join-Path $WorkDir $GoVersion
$goExe = Join-Path $goRoot 'go\bin\go.exe'
if (-not (Test-Path $goExe)) {
  $zip = Join-Path $WorkDir "$GoVersion.windows-amd64.zip"
  Invoke-WebRequest -UseBasicParsing -Uri "https://go.dev/dl/$GoVersion.windows-amd64.zip" -OutFile $zip
  $h = (Get-FileHash -Algorithm SHA256 $zip).Hash.ToLower()
  if ($h -ne $GoSha256) { throw "Go archive SHA-256 mismatch: $h" }
  if (Test-Path $goRoot) { Remove-Item -Recurse -Force $goRoot }
  Expand-Archive -Path $zip -DestinationPath $goRoot
  Remove-Item $zip
}

# ---- Source --------------------------------------------------------------------
$src = Join-Path $WorkDir 'gvisor-tap-vsock'
if (Test-Path $src) { Remove-Item -Recurse -Force $src }
Run 'git' @('init', '--quiet', $src)
Run 'git' @('-C', $src, 'fetch', '--quiet', '--depth', '1', $Repo, "refs/tags/${Tag}:refs/tags/$Tag")
Run 'git' @('-C', $src, '-c', 'advice.detachedHead=false', 'checkout', '--quiet', $Tag)
$head = (& git -C $src rev-parse HEAD).Trim()
if ($head -ne $Commit) { throw "tag $Tag moved: $head != $Commit" }
foreach ($p in $Patches) {
  Write-Host "applying $($p.Name)"
  Run 'git' @('-C', $src, 'apply', '--whitespace=nowarn', $p.FullName)
}

# ---- Build -------------------------------------------------------------------
$env:GOROOT = Join-Path $goRoot 'go'
$env:GOPATH = Join-Path $WorkDir 'gopath'
$env:GOCACHE = Join-Path $WorkDir 'gocache'
$env:GOTOOLCHAIN = 'local'
$env:GOFLAGS = '-mod=readonly'
$env:GOOS = 'windows'; $env:GOARCH = 'amd64'; $env:CGO_ENABLED = '0'
$ldflags = "-s -w -X github.com/containers/gvisor-tap-vsock/pkg/types.gitVersion=$Tag -H=windowsgui -buildid="
Push-Location $src
try {
  Run $goExe @('build', '-trimpath', '-buildvcs=false', '-ldflags', $ldflags, '-o', (Join-Path $OutDir 'gvproxy.exe'), './cmd/gvproxy')
} finally { Pop-Location }
Copy-Item (Join-Path $src 'LICENSE') (Join-Path $OutDir 'LICENSE-gvproxy.txt') -Force

# Fail hard if an output is missing (errors above are non-terminating).
foreach ($f in 'gvproxy.exe', 'LICENSE-gvproxy.txt') {
  if (-not (Test-Path -PathType Leaf (Join-Path $OutDir $f))) { throw "missing output: $OutDir\$f" }
}

$sum = '{0}  gvproxy.exe' -f (Get-FileHash -Algorithm SHA256 (Join-Path $OutDir 'gvproxy.exe')).Hash.ToLower()
Set-Content -Path (Join-Path $OutDir 'SHA256SUMS') -Value $sum -Encoding ascii
$info = @(
  "gvisor-tap-vsock: $Repo $Tag @ $Commit",
  "go: $((& $goExe version).Trim())",
  "target: windows/amd64 (CGO_ENABLED=0, -H=windowsgui, -trimpath)"
) + @($Patches | ForEach-Object { "patch: {0}  {1}" -f (Get-FileHash -Algorithm SHA256 $_.FullName).Hash.ToLower(), $_.Name })
Set-Content -Path (Join-Path $OutDir 'BUILDINFO.txt') -Encoding ascii -Value $info
if (-not (Test-Path -PathType Leaf (Join-Path $OutDir 'BUILDINFO.txt'))) { throw "missing output: $OutDir\BUILDINFO.txt" }
Write-Host $sum
