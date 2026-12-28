<#
.SYNOPSIS
  Per-user install of nanosandbox on Windows (no admin needed).

.DESCRIPTION
  Copies the release files into %USERPROFILE%\.nanosandbox\bin (or
  $env:NANOSB_HOME\bin), adds that directory to the *user* PATH, and checks
  the machine with nanosb-win-setup. If the Windows Hypervisor Platform
  feature is off, it offers to enable it in a separate elevated window (the
  only step that needs admin; a restart follows).

  Everything added is recorded in <home>\install.json; uninstall.ps1 removes
  exactly that.

  -Source is a directory with the release layout (bin\*.exe, bin\*.dll,
  bin\krun-init, SHA256SUMS) or a release zip; files are verified against
  SHA256SUMS before anything is copied.

  Without -Source, the release zip is downloaded from GitHub: the latest
  release, or -Version (default: $env:NANOSB_VERSION). The zip is checked
  against its published .sha256 first. $env:NANOSB_RELEASE_URL replaces the
  download location (a directory URL holding nanosb-windows-amd64.zip and
  its .sha256; file:// works), for mirrors and tests.

.EXAMPLE
  powershell -ExecutionPolicy Bypass -c "irm https://github.com/nanosandboxai/nanosandbox/releases/latest/download/install.ps1 | iex"

.EXAMPLE
  powershell -ExecutionPolicy Bypass -File install.ps1 -Source .\nanosb-windows-amd64.zip
#>
[CmdletBinding()]
param(
  # A release zip or an unpacked release directory; default: download it.
  [string]$Source,
  # The release to download when -Source is not given (e.g. 0.4.0); default: the latest.
  [string]$Version = $env:NANOSB_VERSION,
  # Answer the HypervisorPlatform prompt: Ask (default), Yes, No.
  [ValidateSet('Ask', 'Yes', 'No')] [string]$EnableHypervisorPlatform = 'Ask',
  # Do not touch the user PATH.
  [switch]$NoPath
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

function Get-NanosbHome {
  if ($env:NANOSB_HOME) { return $env:NANOSB_HOME }
  return Join-Path $env:USERPROFILE '.nanosandbox'
}

$home_ = Get-NanosbHome
$bin = Join-Path $home_ 'bin'
$record = Join-Path $home_ 'install.json'

# ---- Download the release zip (no -Source) ---------------------------------------
$download = $null
if (-not $Source) {
  $asset = 'nanosb-windows-amd64.zip'
  $base = if ($env:NANOSB_RELEASE_URL) {
    $env:NANOSB_RELEASE_URL.TrimEnd('/')
  } elseif ($Version) {
    "https://github.com/nanosandboxai/nanosandbox/releases/download/v$($Version.TrimStart('v'))"
  } else {
    'https://github.com/nanosandboxai/nanosandbox/releases/latest/download'
  }
  $download = Join-Path ([IO.Path]::GetTempPath()) "nanosb-download-$([guid]::NewGuid())"
  New-Item -ItemType Directory -Force -Path $download | Out-Null
  $zipPath = Join-Path $download $asset
  Write-Host "downloading $base/$asset"
  # Windows PowerShell 5.1 may default to TLS 1.0; GitHub needs TLS 1.2.
  [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12
  $ProgressPreference = 'SilentlyContinue'
  function Get-Asset([string]$url, [string]$out) {
    $u = [Uri]$url
    if ($u.IsFile) { Copy-Item -LiteralPath $u.LocalPath -Destination $out }
    else { Invoke-WebRequest -UseBasicParsing -Uri $url -OutFile $out }
  }
  try {
    Get-Asset "$base/$asset" $zipPath
    Get-Asset "$base/$asset.sha256" "$zipPath.sha256"
  } catch {
    Remove-Item -Recurse -Force $download -ErrorAction SilentlyContinue
    throw "download from $base failed: $($_.Exception.Message)"
  }
  $want = ((Get-Content "$zipPath.sha256" -Raw).Trim() -split '\s+')[0].ToLower()
  $got = (Get-FileHash -Algorithm SHA256 $zipPath).Hash.ToLower()
  if ($got -ne $want) {
    Remove-Item -Recurse -Force $download -ErrorAction SilentlyContinue
    throw "SHA-256 mismatch for the downloaded ${asset}: $got != $want"
  }
  $Source = $zipPath
}

# ---- Unpack and verify the source ---------------------------------------------
$tmp = $null
$Source = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Source)
if (Test-Path -PathType Leaf $Source) {
  $tmp = Join-Path ([IO.Path]::GetTempPath()) "nanosb-install-$([guid]::NewGuid())"
  Expand-Archive -Path $Source -DestinationPath $tmp
  $root = $tmp
} else {
  $root = $Source
}
try {
  $sums = Join-Path $root 'SHA256SUMS'
  if (-not (Test-Path $sums)) { throw "SHA256SUMS missing in $Source" }
  $files = @()
  foreach ($line in Get-Content $sums) {
    if (-not $line.Trim()) { continue }
    $hash, $rel = $line -split '\s+', 2
    $rel = $rel -replace '/', '\'
    if ($rel -notlike 'bin\*') { continue }   # only bin\ is installed
    $p = Join-Path $root $rel
    if (-not (Test-Path -PathType Leaf $p)) { throw "missing $rel" }
    $actual = (Get-FileHash -Algorithm SHA256 $p).Hash.ToLower()
    if ($actual -ne $hash) { throw "SHA-256 mismatch for ${rel}: $actual != $hash" }
    $files += $rel.Substring(4)
  }
  if (-not $files) { throw "no bin\ files listed in SHA256SUMS" }

  # ---- Copy -------------------------------------------------------------------
  # A marker, not the install record, says the home is ours: it survives a
  # plain uninstall (which keeps user data), so a later -RemoveData still
  # knows the directory did not exist before nanosandbox.
  $marker = Join-Path $home_ '.nanosb-created'
  $createdHome = -not (Test-Path $home_)
  New-Item -ItemType Directory -Force -Path $bin | Out-Null
  if ($createdHome) { Set-Content -Path $marker -Value 'created by install.ps1' -Encoding ascii }
  $previous = @()
  if (Test-Path $record) { $previous = @((Get-Content $record -Raw | ConvertFrom-Json).files) }
  foreach ($f in $files) {
    $dst = Join-Path $bin $f
    Copy-Item -Force (Join-Path $root "bin\$f") $dst
    # A zip downloaded in a browser and unpacked in Explorer marks every file
    # as from the internet (Zone.Identifier), and SmartScreen then stops the
    # unsigned executables. The files were just checked against SHA256SUMS.
    Unblock-File -LiteralPath $dst
  }
  Write-Host "installed $($files.Count) files into $bin"
} finally {
  if ($tmp) { Remove-Item -Recurse -Force $tmp -ErrorAction SilentlyContinue }
  if ($download) { Remove-Item -Recurse -Force $download -ErrorAction SilentlyContinue }
}

# ---- User PATH ------------------------------------------------------------------
# The exact text appended is recorded, so uninstall restores the value byte
# for byte (other entries, empty entries and a trailing ';' untouched).
$addedPath = $false
$pathSuffix = $null
if (-not $NoPath) {
  $userPath = [Environment]::GetEnvironmentVariable('Path', 'User')
  if (-not $userPath) { $userPath = '' }
  if (($userPath -split ';') -notcontains $bin) {
    $pathSuffix = if ($userPath -eq '' -or $userPath.EndsWith(';')) { $bin } else { ";$bin" }
    [Environment]::SetEnvironmentVariable('Path', $userPath + $pathSuffix, 'User')
    $addedPath = $true
    Write-Host "added $bin to the user PATH (new terminals pick it up)"
  }
}

# ---- Record what was added (merged with an earlier install) ---------------------
$prevRec = if (Test-Path $record) { Get-Content $record -Raw | ConvertFrom-Json } else { $null }
$rec = [ordered]@{
  version     = 1
  home        = $home_
  bin         = $bin
  files       = @(($previous + $files) | Sort-Object -Unique)
  added_path  = [bool]($addedPath -or ($prevRec -and $prevRec.added_path))
  path_suffix = if ($addedPath) { $pathSuffix } elseif ($prevRec -and $prevRec.PSObject.Properties['path_suffix']) { $prevRec.path_suffix } else { $null }
  created_home = [bool](Test-Path (Join-Path $home_ '.nanosb-created'))
  installed_at = (Get-Date).ToUniversalTime().ToString('o')
}
# ASCII with every other character as \uXXXX: Windows PowerShell's
# ConvertTo-Json leaves "ü" as is, and -Encoding ascii would store it as "?"
# (a non-ASCII home could then not be uninstalled).
$json = [regex]::Replace(($rec | ConvertTo-Json), '[^\x00-\x7F]', { param($m) '\u{0:x4}' -f [int][char]$m.Value })
Set-Content -Path $record -Value $json -Encoding ascii

# ---- Prerequisites ----------------------------------------------------------------
$setup = Join-Path $bin 'nanosb-win-setup.exe'
if (-not (Test-Path $setup)) { throw "nanosb-win-setup.exe not in the release" }
$json = & $setup check --json --deps $bin --home $home_
$setupExit = $LASTEXITCODE
$report = $null
try { $report = ($json -join "`n") | ConvertFrom-Json } catch { }
if (-not $report -or -not $report.PSObject.Properties['checks']) {
  # The check did not run at all: report why instead of failing on its output.
  $code = '0x{0:X8}' -f $setupExit
  $why = if ($setupExit -eq -1073741515) { 'a DLL it needs is missing (STATUS_DLL_NOT_FOUND)' } else { "it exited with $code and printed no report" }
  throw "nanosandbox was copied to $bin, but nanosb-win-setup.exe could not run: $why. Remove it with uninstall.ps1 and report this with the release version."
}
foreach ($c in $report.checks) {
  $tag = $c.status.ToUpper()
  Write-Host ("[{0}] {1}: {2}" -f $tag, $c.title, $c.detail)
  if ($c.PSObject.Properties['fix']) { Write-Host "       fix: $($c.fix)" }
}
$whp = $report.checks | Where-Object { $_.id -eq 'hypervisor_platform' }
if ($whp -and $whp.status -ne 'pass' -and $whp.detail -like '*not enabled*') {
  $go = switch ($EnableHypervisorPlatform) {
    'Yes' { $true }
    'No' { $false }
    default { (Read-Host 'Enable the Windows Hypervisor Platform feature now? An administrator prompt opens, then Windows must restart. [y/N]') -match '^(y|yes)$' }
  }
  if ($go) {
    $cmd = 'Enable-WindowsOptionalFeature -Online -FeatureName HypervisorPlatform -All -NoRestart'
    $p = Start-Process -FilePath powershell.exe -Verb RunAs -Wait -PassThru `
      -ArgumentList @('-NoProfile', '-Command', $cmd)
    if ($p.ExitCode -eq 0) {
      Write-Host 'HypervisorPlatform enabled. Restart Windows, then run: nanosb doctor'
    } else {
      Write-Warning "enabling HypervisorPlatform failed (exit $($p.ExitCode)); run as admin: $cmd"
    }
  }
}
$failed = @($report.checks | Where-Object { $_.status -eq 'fail' })
if ($failed) {
  Write-Host "nanosandbox is installed, but $($failed.Count) check(s) failed; fix them before running sandboxes."
  exit 1
}
Write-Host 'nanosandbox is installed and this machine is ready.'
exit 0
