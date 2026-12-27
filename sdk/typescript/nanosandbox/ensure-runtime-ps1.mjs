// ensure-runtime-ps1.mjs — embedded copy of scripts/sdk/ensure-runtime.ps1, the
// Windows runtime provisioner. runtime.mjs writes it to a temp .ps1 when no
// script is found. Kept byte-identical to the script (modulo CRLF) by
// tests/runtime.test.mjs; regenerate it rather than editing by hand.

export const ENSURE_RUNTIME_PS1 = String.raw`# ensure-runtime.ps1 - provision the nanosandbox runtime on Windows.
#
# The Windows counterpart of ensure-runtime.sh. Ensures the runtime
# (nanosb-runtime.exe helper + krun.dll + libkrunfw.dll + krun-init +
# gvproxy.exe + exec-agent, all in bin\) is present under $NANOSB_HOME,
# downloading and verifying nanosandbox-runtime-windows-amd64.zip from the
# release if necessary. Idempotent: exits 0 silently when the helper exists.
# Invoked by each SDK's ManagedRuntime on Windows when the helper is not found:
#
#   powershell.exe -NoProfile -NonInteractive -ExecutionPolicy Bypass -File ensure-runtime.ps1
#
# Config (env):
#   NANOSB_HOME              install root (default %USERPROFILE%\.nanosandbox)
#   NANOSB_VERSION           runtime version to install (required to download)
#   NANOSB_RUNTIME_URL       release base URL (default the GitHub release)
#   NANOSB_RUNTIME_SHA256    expected sha256 of the bundle (default: the checksum
#                            published beside it, <bundle>.sha256)
#   NANOSB_OFFLINE=1         never download (fail if missing)
#
# Needs no administrator rights; works on Windows PowerShell 5.1 and 7. No
# commands of modules that load on demand (Get-FileHash, Expand-Archive): started
# by a program that runs in PowerShell 7, 5.1 inherits its PSModulePath, finds the
# modules of 7 first and can't load them.
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'

function Fail([string]$msg) {
  [Console]::Error.WriteLine("ensure-runtime: $msg")
  exit 1
}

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

# Unpack; nothing outside $into.
function Expand-Zip([string]$path, [string]$into) {
  [void][Reflection.Assembly]::Load('System.IO.Compression.FileSystem, Version=4.0.0.0, Culture=neutral, PublicKeyToken=b77a5c561934e089')
  $sep = [string][IO.Path]::DirectorySeparatorChar
  $root = [IO.Path]::GetFullPath($into).TrimEnd($sep) + $sep
  $archive = [IO.Compression.ZipFile]::OpenRead($path)
  try {
    $files = [Collections.ArrayList]::new()
    foreach ($entry in $archive.Entries) {
      $to = [IO.Path]::GetFullPath([IO.Path]::Combine($root, $entry.FullName.Replace([char]92, [char]47)))
      if (-not $to.StartsWith($root, [StringComparison]::OrdinalIgnoreCase)) {
        Fail "the bundle has a file outside its folder: $($entry.FullName)"
      }
      if (-not $to.EndsWith($sep)) { [void]$files.Add(@($entry, $to)) }
    }
    foreach ($file in $files) {
      [void][IO.Directory]::CreateDirectory([IO.Path]::GetDirectoryName($file[1]))
      [IO.Compression.ZipFileExtensions]::ExtractToFile($file[0], $file[1], $true)
    }
  } finally {
    $archive.Dispose()
  }
}

# Rename what is in $from to its place in $into, over what is there; $last last.
function Move-Files([string]$from, [string]$into, [string]$last) {
  $files = [Collections.ArrayList]@([IO.Directory]::GetFiles($from, '*', [IO.SearchOption]::AllDirectories))
  $files.Remove($last)
  [void]$files.Add($last)
  foreach ($file in $files) {
    $to = [IO.Path]::Combine($into, $file.Substring($from.Length + 1))
    [void][IO.Directory]::CreateDirectory([IO.Path]::GetDirectoryName($to))
    [IO.File]::Delete($to)
    [IO.File]::Move($file, $to)
  }
}

$home_ = $env:NANOSB_HOME
if ([string]::IsNullOrEmpty($home_)) {
  $profileDir = $env:USERPROFILE
  if ([string]::IsNullOrEmpty($profileDir)) { $profileDir = [IO.Path]::GetTempPath() }
  $home_ = Join-Path $profileDir '.nanosandbox'
}
$binDir = Join-Path $home_ 'bin'
$bin = Join-Path $binDir 'nanosb-runtime.exe'

# Already installed -> done.
if (Test-Path -LiteralPath $bin -PathType Leaf) { exit 0 }

$ver = $env:NANOSB_VERSION
if ([string]::IsNullOrEmpty($ver)) {
  Fail "runtime missing at $bin and NANOSB_VERSION is not set"
}
if ($env:NANOSB_OFFLINE -eq '1') {
  Fail 'runtime missing and NANOSB_OFFLINE=1'
}

$arch = $env:PROCESSOR_ARCHITEW6432
if ([string]::IsNullOrEmpty($arch)) { $arch = $env:PROCESSOR_ARCHITECTURE }
if ($arch -ne 'AMD64') { Fail "unsupported architecture $arch (windows-amd64 only)" }

$base = $env:NANOSB_RUNTIME_URL
if ([string]::IsNullOrEmpty($base)) { $base = 'https://github.com/nanosandboxai/nanosandbox/releases/download' }
$asset = 'nanosandbox-runtime-windows-amd64.zip'
$url = "$($base.TrimEnd('/'))/v$ver/$asset"

$tmp = Join-Path ([IO.Path]::GetTempPath()) ("nanosb-ensure-" + [Guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $tmp | Out-Null
$stage = $null
try {
  $zip = Join-Path $tmp $asset
  # TLS 1.2 for Windows PowerShell 5.1 on older .NET defaults.
  [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12

  # The bundle is installed only if it has the expected sha256: the caller's,
  # else the one published beside it.
  $want = "$env:NANOSB_RUNTIME_SHA256".Trim()
  if ($want -eq '') {
    try {
      Invoke-WebRequest -UseBasicParsing -Uri "$url.sha256" -OutFile "$zip.sha256"
    } catch {
      Fail "cannot get the runtime's checksum $url.sha256 ($($_.Exception.Message)); without it, set NANOSB_RUNTIME_SHA256 to the sha256 of $asset"
    }
    $want = "$(Get-Content -LiteralPath "$zip.sha256" -TotalCount 1)".Trim().Split(' ')[0]
  }
  if ($want -notmatch '^[0-9a-fA-F]{64}$') {
    Fail "no sha256 in NANOSB_RUNTIME_SHA256 or $url.sha256; set NANOSB_RUNTIME_SHA256 to the sha256 of $asset"
  }

  [Console]::Error.WriteLine("ensure-runtime: downloading $url")
  try {
    Invoke-WebRequest -UseBasicParsing -Uri $url -OutFile $zip
  } catch {
    Fail "download failed: $($_.Exception.Message)"
  }

  $got = Get-Sha256 $zip
  if ($got -ne $want.ToLowerInvariant()) {
    Fail "sha256 mismatch for $url (expected $want, got $got)"
  }

  # Unpacked beside its place and renamed into it, the helper last: a full disk or
  # a kill in the middle leaves no half of a runtime that the next call takes for
  # installed.
  New-Item -ItemType Directory -Force -Path $binDir | Out-Null
  foreach ($left in [IO.Directory]::GetDirectories($home_, '.ensure-runtime-*')) {
    if ([IO.Directory]::GetCreationTimeUtc($left) -lt [DateTime]::UtcNow.AddHours(-1)) {
      Remove-Item -LiteralPath $left -Recurse -Force -ErrorAction SilentlyContinue
    }
  }
  $stage = [IO.Path]::GetFullPath([IO.Path]::Combine($home_, '.ensure-runtime-' + [Guid]::NewGuid().ToString('N')))
  Expand-Zip $zip $stage
  $helper = [IO.Path]::Combine($stage, 'bin', 'nanosb-runtime.exe')
  if (-not [IO.File]::Exists($helper)) { Fail "install failed (no bin\nanosb-runtime.exe in $asset)" }
  # A stale Docker-netfilter marker would keep bridge networking advertised for
  # firmware without the overlay; the bundle carries a fresh one when it applies.
  Remove-Item -LiteralPath (Join-Path $binDir 'libkrunfw.docker-netfilter') -Force -ErrorAction SilentlyContinue
  Move-Files $stage $home_ $helper
} catch {
  Fail "install failed: $($_.Exception.Message)"
} finally {
  Remove-Item -LiteralPath $tmp -Recurse -Force -ErrorAction SilentlyContinue
  if ($stage) { Remove-Item -LiteralPath $stage -Recurse -Force -ErrorAction SilentlyContinue }
}

if (-not (Test-Path -LiteralPath $bin -PathType Leaf)) { Fail "install failed ($bin missing)" }
[Console]::Error.WriteLine("ensure-runtime: installed $ver into $home_")
exit 0
`;
