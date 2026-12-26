<#
.SYNOPSIS
  Install-test the windows-amd64 release assets on a machine without a Rust
  toolchain (CI: a fresh windows-latest runner).

.DESCRIPTION
  -Dist holds the output of package.ps1. In order:

   1. checksums: the .sha256 sidecars and checksums-windows-amd64.sha256
      match the files; both zips have the expected entries.
   2. install.ps1 (Windows PowerShell 5.1, as users run it) installs
      nanosb-windows-amd64.zip into a temporary NANOSB_HOME; the machine
      check may fail only on WHP checks (hosted runners have no WHP).
   3. nanosb --version prints -Version; nanosb doctor --format json reports
      windows and fails only WHP-related checks.
   4. nanosb-runtime.exe from the install answers hello with the VM verbs,
      docker and docker_bridge (check_hello.py over the Python SDK's
      connection, through scripts/sdk/with-helper.ps1).
   5. ensure-runtime.ps1 installs nanosandbox-runtime-windows-amd64.zip
      served over local HTTP as releases/download/v<version>/, checked
      against its published .sha256 or NANOSB_RUNTIME_SHA256; a wrong sha256,
      no published one and NANOSB_OFFLINE=1 install nothing; the installed
      helper answers hello.
   6. uninstall.ps1 removes the install.

  Prints RELEASE_WINDOWS_VERIFY_OK on success; throws on the first failure.
  Needs python on PATH (steps 4, 5).
#>
[CmdletBinding()]
param(
  [Parameter(Mandatory)] [string]$Dist,
  [Parameter(Mandatory)] [string]$Version
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
$ProgressPreference = 'SilentlyContinue'

$repo = (Resolve-Path (Join-Path $PSScriptRoot '..\..\..')).Path
$Dist = (Resolve-Path -LiteralPath $Dist).Path
function Assert($cond, [string]$msg) { if (-not $cond) { throw "ASSERT: $msg" } }
function Step([string]$m) { Write-Host "`n=== $m ===" }
function Get-Sha([string]$p) { (Get-FileHash -Algorithm SHA256 -LiteralPath $p).Hash.ToLowerInvariant() }

# Checks a hosted runner (no nested virtualization) is expected to fail.
$whpChecks = @('firmware_virtualization', 'hypervisor_platform', 'whp_partition')
# nanosb doctor check names that are about WHP / the hypervisor.
$whpDoctor = '(?i)whp|hypervisor|virtuali'

$userZip = Join-Path $Dist 'nanosb-windows-amd64.zip'
$sdkZip = Join-Path $Dist 'nanosandbox-runtime-windows-amd64.zip'
$work = Join-Path ([IO.Path]::GetTempPath()) "nanosb-release-verify-$([guid]::NewGuid().ToString('N').Substring(0, 8))"
New-Item -ItemType Directory -Force -Path $work | Out-Null
$pathBefore = [Environment]::GetEnvironmentVariable('Path', 'User')
$server = $null
try {
  # ---- 1. checksums and zip layout -------------------------------------------
  Step '1. checksums and layout'
  foreach ($z in $userZip, $sdkZip) {
    $want, $name = (Get-Content -LiteralPath "$z.sha256" | Select-Object -First 1) -split '\s+', 2
    Assert ($name -eq (Split-Path -Leaf $z)) "sidecar of $z names '$name'"
    Assert ((Get-Sha $z) -eq $want) "sidecar sha256 mismatch for $z"
  }
  $listed = @{}
  foreach ($line in Get-Content -LiteralPath (Join-Path $Dist 'checksums-windows-amd64.sha256')) {
    if (-not $line.Trim()) { continue }
    $h, $n = $line -split '\s+', 2
    $n = $n -replace '^\./', ''
    Assert ((Get-Sha (Join-Path $Dist $n)) -eq $h) "checksums-windows-amd64.sha256: mismatch for $n"
    $listed[$n] = $true
  }
  foreach ($n in 'nanosb-windows-amd64.zip', 'nanosandbox-runtime-windows-amd64.zip', 'install.ps1', 'uninstall.ps1') {
    Assert $listed.ContainsKey($n) "checksums-windows-amd64.sha256 does not list $n"
  }
  Add-Type -AssemblyName System.IO.Compression.FileSystem
  function Get-Entries([string]$zip) {
    $a = [IO.Compression.ZipFile]::OpenRead($zip)
    try { @($a.Entries | ForEach-Object { $_.FullName }) } finally { $a.Dispose() }
  }
  $userEntries = Get-Entries $userZip
  foreach ($e in 'bin/nanosb.exe', 'bin/nanosb-runtime.exe', 'bin/nanosb-win-setup.exe', 'bin/krun.dll',
      'bin/libkrunfw.dll', 'bin/libkrunfw.docker-netfilter', 'bin/gvproxy.exe', 'bin/krun-init',
      'bin/exec-agent', 'SHA256SUMS', 'install.ps1', 'uninstall.ps1', 'LICENSE', 'BUILDINFO.txt') {
    Assert ($userEntries -contains $e) "nanosb-windows-amd64.zip lacks $e (has: $($userEntries -join ', '))"
  }
  $sdkEntries = Get-Entries $sdkZip
  foreach ($e in 'bin/nanosb-runtime.exe', 'bin/krun.dll', 'bin/libkrunfw.dll', 'bin/libkrunfw.docker-netfilter',
      'bin/gvproxy.exe', 'bin/krun-init', 'bin/exec-agent') {
    Assert ($sdkEntries -contains $e) "nanosandbox-runtime-windows-amd64.zip lacks $e (has: $($sdkEntries -join ', '))"
  }
  Write-Host 'checksums and layout OK'

  # ---- 2. install.ps1 ------------------------------------------------------------
  Step '2. install.ps1 into a temporary NANOSB_HOME'
  $env:NANOSB_HOME = Join-Path $work 'home'
  $bin = Join-Path $env:NANOSB_HOME 'bin'
  & powershell.exe -NoProfile -ExecutionPolicy Bypass -File (Join-Path $Dist 'install.ps1') -Source $userZip -EnableHypervisorPlatform No
  $installRc = $LASTEXITCODE
  Write-Host "install.ps1 exit: $installRc"
  foreach ($e in $userEntries | Where-Object { $_ -like 'bin/*' }) {
    Assert (Test-Path -LiteralPath (Join-Path $env:NANOSB_HOME ($e -replace '/', '\'))) "not installed: $e"
  }
  Assert (Test-Path (Join-Path $env:NANOSB_HOME 'install.json')) 'install.json missing'
  Assert (([Environment]::GetEnvironmentVariable('Path', 'User') -split ';') -contains $bin) 'bin not on the user PATH'
  $setupJson = & (Join-Path $bin 'nanosb-win-setup.exe') check --json --deps $bin --home $env:NANOSB_HOME
  $setupRc = $LASTEXITCODE
  $report = ($setupJson -join "`n") | ConvertFrom-Json
  $failed = @($report.checks | Where-Object { $_.status -eq 'fail' } | ForEach-Object { $_.id })
  Write-Host "nanosb-win-setup check: exit $setupRc, failed: $($failed -join ', ')"
  foreach ($id in $failed) { Assert ($whpChecks -contains $id) "machine check '$id' failed (only WHP checks may fail here)" }
  foreach ($id in 'windows_build', 'arch', 'deps', 'disk') {
    Assert (@($report.checks | Where-Object { $_.id -eq $id -and $_.status -ne 'fail' }).Count -eq 1) "check $id did not pass"
  }
  Assert (($installRc -eq 0) -eq ($failed.Count -eq 0)) "install.ps1 exit $installRc disagrees with failed checks [$($failed -join ', ')]"

  # ---- 3. nanosb --version / doctor ---------------------------------------------
  Step '3. nanosb --version and doctor'
  $nanosb = Join-Path $bin 'nanosb.exe'
  $ver = (& $nanosb --version) -join ' '
  Write-Host $ver
  Assert ($LASTEXITCODE -eq 0) "nanosb --version exit $LASTEXITCODE"
  Assert ($ver -match [regex]::Escape($Version)) "nanosb --version '$ver' does not show $Version"
  $doctorOut = & $nanosb doctor --format json
  $doctorRc = $LASTEXITCODE
  Write-Host ($doctorOut -join "`n")
  $doctor = ($doctorOut -join "`n") | ConvertFrom-Json
  Assert ($doctor.platform -eq 'windows') "doctor platform $($doctor.platform)"
  foreach ($e in @($doctor.errors)) {
    Assert ("$($e.check) $($e.message)" -match $whpDoctor) "doctor check '$($e.check)' failed: $($e.message)"
  }
  Assert (($doctorRc -eq 0) -eq [bool]$doctor.ok) "doctor exit $doctorRc disagrees with ok=$($doctor.ok)"

  # ---- 4. installed helper answers hello ------------------------------------------
  Step '4. nanosb-runtime.exe hello (installed layout)'
  $helloTest = @((Join-Path $PSScriptRoot 'check_hello.py'))
  & pwsh -NoProfile -File (Join-Path $repo 'scripts\sdk\with-helper.ps1') -Helper (Join-Path $bin 'nanosb-runtime.exe') -WithDeps python @helloTest
  Assert ($LASTEXITCODE -eq 0) "hello against the installed helper failed (exit $LASTEXITCODE)"

  # ---- 5. ensure-runtime.ps1 with the SDK bundle -----------------------------------
  Step '5. ensure-runtime.ps1 with the SDK bundle'
  $www = Join-Path $work 'www'
  New-Item -ItemType Directory -Force -Path (Join-Path $www "v$Version") | Out-Null
  Copy-Item -LiteralPath $sdkZip -Destination (Join-Path $www "v$Version")
  $port = Get-Random -Minimum 20000 -Maximum 40000
  $server = Start-Process -FilePath python -ArgumentList @('-m', 'http.server', "$port", '--bind', '127.0.0.1', '--directory', $www) -PassThru -NoNewWindow
  $base = "http://127.0.0.1:$port"
  $deadline = (Get-Date).AddSeconds(30)
  while ($true) {
    try { Invoke-WebRequest -UseBasicParsing -Uri "$base/" -TimeoutSec 2 | Out-Null; break } catch {
      if ((Get-Date) -gt $deadline) { throw "local HTTP server on $port never answered" }
      Start-Sleep -Milliseconds 200
    }
  }
  $sdkSha = ((Get-Content -LiteralPath "$sdkZip.sha256" | Select-Object -First 1) -split '\s+')[0]
  $ensure = Join-Path $repo 'scripts\sdk\ensure-runtime.ps1'
  function Invoke-Ensure([string]$home_, [hashtable]$vars) {
    $saved = @{}
    $all = @{ NANOSB_HOME = $home_; NANOSB_VERSION = $Version; NANOSB_RUNTIME_URL = $base; NANOSB_RUNTIME_SHA256 = $null; NANOSB_OFFLINE = $null }
    foreach ($k in $vars.Keys) { $all[$k] = $vars[$k] }
    foreach ($k in $all.Keys) { $saved[$k] = [Environment]::GetEnvironmentVariable($k); [Environment]::SetEnvironmentVariable($k, $all[$k]) }
    try {
      & powershell.exe -NoProfile -NonInteractive -ExecutionPolicy Bypass -File $ensure | Out-Host
      return $LASTEXITCODE
    } finally {
      foreach ($k in $saved.Keys) { [Environment]::SetEnvironmentVariable($k, $saved[$k]) }
    }
  }
  $sdkHome = Join-Path $work 'sdk-home'
  $rc = Invoke-Ensure (Join-Path $work 'sdk-offline') @{ NANOSB_OFFLINE = '1' }
  Assert ($rc -ne 0) 'NANOSB_OFFLINE=1 did not refuse'
  Assert (-not (Test-Path (Join-Path $work 'sdk-offline\bin\nanosb-runtime.exe'))) 'NANOSB_OFFLINE=1 installed the helper'
  $rc = Invoke-Ensure (Join-Path $work 'sdk-badsha') @{ NANOSB_RUNTIME_SHA256 = ('0' * 64) }
  Assert ($rc -ne 0) 'a wrong NANOSB_RUNTIME_SHA256 was accepted'
  Assert (-not (Test-Path (Join-Path $work 'sdk-badsha\bin\nanosb-runtime.exe'))) 'a wrong sha256 installed the helper'
  # The web server has no <bundle>.sha256 yet, like a mirror without one.
  $rc = Invoke-Ensure (Join-Path $work 'sdk-nosum') @{}
  Assert ($rc -ne 0) 'a bundle without a published checksum was accepted'
  Assert (-not (Test-Path (Join-Path $work 'sdk-nosum'))) 'an unverified bundle wrote into the install folder'
  $rc = Invoke-Ensure $sdkHome @{ NANOSB_RUNTIME_SHA256 = $sdkSha }
  Assert ($rc -eq 0) "ensure-runtime.ps1 failed with the release sha256 (exit $rc)"
  foreach ($e in $sdkEntries | Where-Object { $_ -like 'bin/*' }) {
    Assert (Test-Path -LiteralPath (Join-Path $sdkHome ($e -replace '/', '\'))) "ensure-runtime did not install $e"
  }
  $sum = Join-Path $www "v$Version\$(Split-Path -Leaf $sdkZip).sha256"
  [IO.File]::WriteAllText($sum, ('0' * 64) + "  $(Split-Path -Leaf $sdkZip)`n")
  $rc = Invoke-Ensure (Join-Path $work 'sdk-wrongsum') @{}
  Assert ($rc -ne 0) 'a bundle that does not match its published checksum was accepted'
  Assert (-not (Test-Path (Join-Path $work 'sdk-wrongsum'))) 'a mismatched bundle wrote into the install folder'
  Copy-Item -LiteralPath "$sdkZip.sha256" -Destination $sum -Force
  $rc = Invoke-Ensure (Join-Path $work 'sdk-published') @{}
  Assert ($rc -eq 0) "ensure-runtime.ps1 failed with the published checksum (exit $rc)"
  Assert (Test-Path (Join-Path $work 'sdk-published\bin\nanosb-runtime.exe')) 'the published checksum did not install the helper'
  $rc = Invoke-Ensure $sdkHome @{ NANOSB_OFFLINE = '1' }
  Assert ($rc -eq 0) 'ensure-runtime.ps1 is not idempotent offline once installed'
  & pwsh -NoProfile -File (Join-Path $repo 'scripts\sdk\with-helper.ps1') -Helper (Join-Path $sdkHome 'bin\nanosb-runtime.exe') -WithDeps python @helloTest
  Assert ($LASTEXITCODE -eq 0) "hello against the SDK-installed helper failed (exit $LASTEXITCODE)"

  # ---- 6. uninstall.ps1 ------------------------------------------------------------
  Step '6. uninstall.ps1'
  & powershell.exe -NoProfile -ExecutionPolicy Bypass -File (Join-Path $Dist 'uninstall.ps1')
  Assert ($LASTEXITCODE -eq 0) "uninstall.ps1 exit $LASTEXITCODE"
  Assert (-not (Test-Path (Join-Path $bin 'nanosb.exe'))) 'uninstall left nanosb.exe'
  Assert ([Environment]::GetEnvironmentVariable('Path', 'User') -eq $pathBefore) 'uninstall did not restore the user PATH'

  Write-Host "`nRELEASE_WINDOWS_VERIFY_OK"
} finally {
  if ($server -and -not $server.HasExited) { Stop-Process -Id $server.Id -Force -ErrorAction SilentlyContinue }
  Remove-Item -LiteralPath $work -Recurse -Force -ErrorAction SilentlyContinue
}
