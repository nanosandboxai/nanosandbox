<#
.SYNOPSIS
  End-to-end test of install.ps1 / uninstall.ps1 as the current user.

.DESCRIPTION
  Builds a release-layout directory from -Bin (the files to ship, e.g. the
  unpacked deps zip's bin\ plus nanosb-win-setup.exe), installs it into a
  temporary NANOSB_HOME, checks files, SHA256SUMS verification, the install
  record, the user PATH and the prerequisite report; then uninstalls and
  checks that the files, the record and the PATH entry are gone and the
  user PATH is exactly what it was. Prints INSTALL_TEST_OK on success.
#>
param([Parameter(Mandatory)] [string]$Bin)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
function Assert($cond, $msg) { if (-not $cond) { throw "ASSERT: $msg" } }

$here = $PSScriptRoot
$work = Join-Path ([IO.Path]::GetTempPath()) "nanosb-install-test-$([guid]::NewGuid())"
$rel = Join-Path $work 'release'
New-Item -ItemType Directory -Force -Path (Join-Path $rel 'bin') | Out-Null
Copy-Item (Join-Path $Bin '*') (Join-Path $rel 'bin')
$sums = Get-ChildItem -File (Join-Path $rel 'bin') | ForEach-Object {
  '{0}  bin/{1}' -f (Get-FileHash -Algorithm SHA256 $_.FullName).Hash.ToLower(), $_.Name
}
Set-Content -Path (Join-Path $rel 'SHA256SUMS') -Value $sums -Encoding ascii
$zip = Join-Path $work 'release.zip'
Compress-Archive -Path (Join-Path $rel '*') -DestinationPath $zip

$pathBefore = [Environment]::GetEnvironmentVariable('Path', 'User')
$env:NANOSB_HOME = Join-Path $work 'home'
try {
  # 0. -RemoveData never deletes a home that existed before the install.
  $pre = Join-Path $work 'prehome'
  New-Item -ItemType Directory -Force (Join-Path $pre 'mine') | Out-Null
  $env:NANOSB_HOME = $pre
  & powershell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $here 'install.ps1') -Source $zip -EnableHypervisorPlatform No | Out-Null
  & powershell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $here 'uninstall.ps1') -RemoveData | Out-Null
  Assert (Test-Path (Join-Path $pre 'mine')) '-RemoveData deleted a pre-existing home'
  Assert (-not (Test-Path (Join-Path $pre 'bin'))) 'bin left in pre-existing home'
  Assert ([Environment]::GetEnvironmentVariable('Path', 'User') -eq $pathBefore) 'user PATH not restored (pre-existing home)'
  $env:NANOSB_HOME = Join-Path $work 'home'

  # 1. A tampered release is refused before anything is installed.
  $bad = Join-Path $work 'bad'
  Copy-Item -Recurse $rel $bad
  Add-Content -Path (Join-Path $bad 'bin\gvproxy.exe') -Value 'x'
  $refused = $false
  try { & (Join-Path $here 'install.ps1') -Source $bad -EnableHypervisorPlatform No } catch { $refused = $_.Exception.Message -like '*SHA-256 mismatch*' }
  Assert $refused 'tampered release was not refused'
  Assert (-not (Test-Path $env:NANOSB_HOME)) 'tampered install left files behind'

  # 2. Install from the zip.
  & powershell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $here 'install.ps1') -Source $zip -EnableHypervisorPlatform No
  Write-Host "install exit: $LASTEXITCODE"
  Assert ($LASTEXITCODE -eq 0) "install reported failed checks (exit $LASTEXITCODE)"
  $binDir = Join-Path $env:NANOSB_HOME 'bin'
  foreach ($f in Get-ChildItem -File (Join-Path $rel 'bin')) {
    Assert (Test-Path (Join-Path $binDir $f.Name)) "missing installed $($f.Name)"
  }
  $rec = Get-Content (Join-Path $env:NANOSB_HOME 'install.json') -Raw | ConvertFrom-Json
  Assert ($rec.added_path) 'record says PATH not added'
  $userPath = [Environment]::GetEnvironmentVariable('Path', 'User')
  Assert (($userPath -split ';') -contains $binDir) 'bin not on the user PATH'

  # 3. Reinstall is idempotent (no duplicate PATH entry).
  & powershell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $here 'install.ps1') -Source $zip -EnableHypervisorPlatform No | Out-Null
  $count = @(([Environment]::GetEnvironmentVariable('Path', 'User') -split ';') | Where-Object { $_ -eq $binDir }).Count
  Assert ($count -eq 1) "PATH entry count $count after reinstall"

  # 4. User data survives a plain uninstall; -RemoveData removes the home.
  New-Item -ItemType Directory -Force (Join-Path $env:NANOSB_HOME 'sandboxes\keep') | Out-Null
  & powershell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $here 'uninstall.ps1')
  Assert ($LASTEXITCODE -eq 0) 'uninstall failed'
  Assert (-not (Test-Path $binDir)) 'bin left behind'
  Assert (-not (Test-Path (Join-Path $env:NANOSB_HOME 'install.json'))) 'record left behind'
  Assert (Test-Path (Join-Path $env:NANOSB_HOME 'sandboxes\keep')) 'user data removed without -RemoveData'
  $pathAfter = [Environment]::GetEnvironmentVariable('Path', 'User')
  Assert ($pathAfter -eq $pathBefore) "user PATH not restored: '$pathAfter' vs '$pathBefore'"

  & powershell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $here 'install.ps1') -Source $zip -EnableHypervisorPlatform No | Out-Null
  & powershell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $here 'uninstall.ps1') -RemoveData
  Assert (-not (Test-Path $env:NANOSB_HOME)) 'home left behind with -RemoveData'
  Assert ([Environment]::GetEnvironmentVariable('Path', 'User') -eq $pathBefore) 'user PATH not restored after -RemoveData'
  # 5. Same round trip with a user PATH that has no trailing ';' (and with one).
  foreach ($variant in @($pathBefore.TrimEnd(';'), ($pathBefore.TrimEnd(';') + ';'))) {
    [Environment]::SetEnvironmentVariable('Path', $variant, 'User')
    & powershell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $here 'install.ps1') -Source $zip -EnableHypervisorPlatform No | Out-Null
    Assert ((([Environment]::GetEnvironmentVariable('Path', 'User')) -split ';') -contains $binDir) "bin not added for PATH '$variant'"
    & powershell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $here 'uninstall.ps1') -RemoveData | Out-Null
    $got = [Environment]::GetEnvironmentVariable('Path', 'User')
    Assert ($got -eq $variant) "PATH '$variant' came back as '$got'"
  }
  # Back to the user's own value for the cases below.
  [Environment]::SetEnvironmentVariable('Path', $pathBefore, 'User')
  # 5b. Files marked as downloaded from the internet (a browser download
  #     unpacked in Explorer) are installed without the mark, so SmartScreen
  #     does not stop the unsigned executables.
  $marked = Join-Path $work 'marked'
  Copy-Item -Recurse $rel $marked
  foreach ($f in Get-ChildItem -File -Recurse $marked) {
    Set-Content -LiteralPath $f.FullName -Stream Zone.Identifier -Value "[ZoneTransfer]`r`nZoneId=3"
  }
  & powershell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $here 'install.ps1') -Source $marked -EnableHypervisorPlatform No | Out-Null
  Assert ($LASTEXITCODE -eq 0) "install of marked files failed (exit $LASTEXITCODE)"
  foreach ($f in Get-ChildItem -File $binDir) {
    $zone = Get-Item -LiteralPath $f.FullName -Stream Zone.Identifier -ErrorAction SilentlyContinue
    Assert (-not $zone) "$($f.Name) still marked as downloaded from the internet"
  }
  & powershell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $here 'uninstall.ps1') -RemoveData | Out-Null

  # 6. No -Source: the one-line form (`irm .../install.ps1 | iex`) downloads
  #    the release zip, checks its .sha256 and installs it.
  $site = Join-Path $work 'site'
  New-Item -ItemType Directory -Force $site | Out-Null
  Copy-Item $zip (Join-Path $site 'nanosb-windows-amd64.zip')
  $zipSha = (Get-FileHash -Algorithm SHA256 $zip).Hash.ToLower()
  Set-Content -Path (Join-Path $site 'nanosb-windows-amd64.zip.sha256') -Value "$zipSha  nanosb-windows-amd64.zip" -Encoding ascii
  $env:NANOSB_RELEASE_URL = ([Uri]$site).AbsoluteUri
  $oneLine = "Get-Content -Raw '$(Join-Path $here 'install.ps1')' | Invoke-Expression"
  & powershell -NoProfile -ExecutionPolicy Bypass -Command $oneLine
  Assert ($LASTEXITCODE -eq 0) "one-line install failed (exit $LASTEXITCODE)"
  foreach ($f in Get-ChildItem -File (Join-Path $rel 'bin')) {
    Assert (Test-Path (Join-Path $binDir $f.Name)) "one-line install: missing $($f.Name)"
  }
  Assert ((([Environment]::GetEnvironmentVariable('Path', 'User')) -split ';') -contains $binDir) 'one-line install: bin not on the user PATH'
  Assert (-not (Get-ChildItem ([IO.Path]::GetTempPath()) -Filter 'nanosb-download-*' -ErrorAction SilentlyContinue)) 'download directory left behind'
  & powershell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $here 'uninstall.ps1') -RemoveData | Out-Null
  Assert (-not (Test-Path $env:NANOSB_HOME)) 'home left behind after the one-line install'

  # 7. A download whose zip does not match its .sha256 is refused, and
  #    nothing is installed.
  Set-Content -Path (Join-Path $site 'nanosb-windows-amd64.zip.sha256') -Value "$('0' * 64)  nanosb-windows-amd64.zip" -Encoding ascii
  # The child's error goes to stderr; capture it without stopping this script.
  $ErrorActionPreference = 'Continue'
  $out = & powershell -NoProfile -ExecutionPolicy Bypass -Command $oneLine 2>&1 | Out-String
  $code = $LASTEXITCODE
  $ErrorActionPreference = 'Stop'
  Assert ($code -ne 0) 'a download with a wrong .sha256 was installed'
  Assert ($out -like '*SHA-256 mismatch for the downloaded*') "wrong refusal: $out"
  Assert (-not (Test-Path $env:NANOSB_HOME)) 'a refused download left files behind'
  Remove-Item Env:\NANOSB_RELEASE_URL

  # 8. A machine check that cannot run (e.g. a DLL it needs is missing) is
  #    reported as such, not as a broken report; uninstall still works.
  $noRun = Join-Path $work 'norun'
  Copy-Item -Recurse $rel $noRun
  Copy-Item -Force (Join-Path $env:SystemRoot 'System32\whoami.exe') (Join-Path $noRun 'bin\nanosb-win-setup.exe')
  $sums = Get-ChildItem -File (Join-Path $noRun 'bin') | ForEach-Object {
    '{0}  bin/{1}' -f (Get-FileHash -Algorithm SHA256 $_.FullName).Hash.ToLower(), $_.Name
  }
  Set-Content -Path (Join-Path $noRun 'SHA256SUMS') -Value $sums -Encoding ascii
  $ErrorActionPreference = 'Continue'
  $out = & powershell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $here 'install.ps1') -Source $noRun -EnableHypervisorPlatform No 2>&1 | Out-String
  $code = $LASTEXITCODE
  $ErrorActionPreference = 'Stop'
  Assert ($code -ne 0) 'install succeeded although the machine check could not run'
  Assert ($out -like '*nanosb-win-setup.exe could not run*') "wrong error for a check that cannot run: $out"
  & powershell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $here 'uninstall.ps1') -RemoveData | Out-Null
  Assert (-not (Test-Path $env:NANOSB_HOME)) 'home left behind after a failed check'
  Assert ([Environment]::GetEnvironmentVariable('Path', 'User') -eq $pathBefore) "user PATH not restored after a failed check: '$([Environment]::GetEnvironmentVariable('Path', 'User'))' vs '$pathBefore'"

  # 9. A home with a space and non-ASCII characters: the record keeps the
  #    real path, and both uninstall.ps1 and the installed
  #    nanosb-win-setup uninstall restore the user PATH from it.
  $env:NANOSB_HOME = Join-Path $work "home $([char]0xFC) $([char]0x4E2D)"
  $wide = Join-Path $env:NANOSB_HOME 'bin'
  foreach ($remover in 'uninstall.ps1', 'nanosb-win-setup') {
    & powershell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $here 'install.ps1') -Source $zip -EnableHypervisorPlatform No | Out-Null
    Assert (Test-Path (Join-Path $wide 'nanosb-win-setup.exe')) "not installed into $wide"
    $r = Get-Content (Join-Path $env:NANOSB_HOME 'install.json') -Raw | ConvertFrom-Json
    Assert ($r.bin -eq $wide) "record bin '$($r.bin)' is not '$wide'"
    Assert (([Environment]::GetEnvironmentVariable('Path', 'User') -split ';') -contains $wide) "$wide not on the user PATH"
    if ($remover -eq 'uninstall.ps1') {
      & powershell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $here 'uninstall.ps1') -RemoveData | Out-Null
    } else {
      & (Join-Path $wide 'nanosb-win-setup.exe') uninstall --home $env:NANOSB_HOME --remove-data | Out-Null
      Assert ($LASTEXITCODE -eq 0) "nanosb-win-setup uninstall exited $LASTEXITCODE"
    }
    Assert (-not (Test-Path $env:NANOSB_HOME)) "non-ASCII home left behind ($remover)"
    Assert ([Environment]::GetEnvironmentVariable('Path', 'User') -eq $pathBefore) "user PATH not restored for a non-ASCII home ($remover)"
  }

  Write-Host 'INSTALL_TEST_OK'

} finally {
  [Environment]::SetEnvironmentVariable('Path', $pathBefore, 'User')
  Remove-Item Env:\NANOSB_HOME -ErrorAction SilentlyContinue
  Remove-Item Env:\NANOSB_RELEASE_URL -ErrorAction SilentlyContinue
  Remove-Item -Recurse -Force $work -ErrorAction SilentlyContinue
}
