# build-runtime-bundle.ps1 - assemble the Windows SDK runtime bundle.
#
# Produces nanosandbox-runtime-windows-amd64.zip (+ .sha256 sidecar), the
# artifact ensure-runtime.ps1 downloads from $NANOSB_RUNTIME_URL/v<version>/
# and unpacks into $NANOSB_HOME. Windows counterpart of build-runtime-bundle.sh.
#
# Bundle layout (zip roots - unpack straight into $NANOSB_HOME):
#   bin\nanosb-runtime.exe   the slim protocol helper
#   bin\krun.dll, bin\libkrunfw.dll, bin\krun-init, bin\gvproxy.exe
#                            WHP support files (the helper loads them from
#                            its own directory)
#   bin\libkrunfw.docker-netfilter
#                            marker: firmware has Docker bridge netfilter
#                            (copied when present in -DepsDir)
#   bin\exec-agent           in-guest exec agent (x86_64 musl)
#
# Usage:
#   scripts\sdk\build-runtime-bundle.ps1 -Version 0.3.0 -Helper target\release\nanosb-runtime.exe `
#       -DepsDir C:\deps -ExecAgent C:\guest-bin\exec-agent [-Out dist]
#
# Prints the artifact path and its sha256 on the last two lines.
param(
  [Parameter(Mandatory = $true)][string]$Version,
  [Parameter(Mandatory = $true)][string]$Helper,
  [Parameter(Mandatory = $true)][string]$DepsDir,
  [Parameter(Mandatory = $true)][string]$ExecAgent,
  [string]$Out = 'dist'
)
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'

$required = @('krun.dll', 'libkrunfw.dll', 'krun-init', 'gvproxy.exe')
foreach ($f in $required) {
  if (-not (Test-Path -LiteralPath (Join-Path $DepsDir $f) -PathType Leaf)) {
    throw "missing $f in $DepsDir"
  }
}
foreach ($f in @($Helper, $ExecAgent)) {
  if (-not (Test-Path -LiteralPath $f -PathType Leaf)) { throw "missing $f" }
}

$stage = Join-Path ([IO.Path]::GetTempPath()) ("nanosb-bundle-" + [Guid]::NewGuid().ToString('N'))
$binDir = Join-Path $stage 'bin'
New-Item -ItemType Directory -Force -Path $binDir | Out-Null
try {
  Copy-Item -LiteralPath $Helper -Destination (Join-Path $binDir 'nanosb-runtime.exe')
  foreach ($f in $required + @('libkrunfw.docker-netfilter')) {
    $src = Join-Path $DepsDir $f
    if (Test-Path -LiteralPath $src -PathType Leaf) { Copy-Item -LiteralPath $src -Destination $binDir }
  }
  Copy-Item -LiteralPath $ExecAgent -Destination (Join-Path $binDir 'exec-agent')

  New-Item -ItemType Directory -Force -Path $Out | Out-Null
  $zip = Join-Path (Resolve-Path -LiteralPath $Out) 'nanosandbox-runtime-windows-amd64.zip'
  Remove-Item -LiteralPath $zip -Force -ErrorAction SilentlyContinue
  Compress-Archive -Path $binDir -DestinationPath $zip
  $sha = (Get-FileHash -Algorithm SHA256 -LiteralPath $zip).Hash.ToLowerInvariant()
  # LF, no BOM: the same sidecar format as build-runtime-bundle.sh (sha256sum -c).
  [IO.File]::WriteAllText("$zip.sha256", "$sha  nanosandbox-runtime-windows-amd64.zip`n", (New-Object Text.UTF8Encoding $false))
  Write-Output "bundle $Version"
  Write-Output $zip
  Write-Output $sha
} finally {
  Remove-Item -LiteralPath $stage -Recurse -Force -ErrorAction SilentlyContinue
}
