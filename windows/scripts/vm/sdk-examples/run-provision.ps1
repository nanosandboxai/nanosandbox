# run-provision.ps1 - each SDK's ManagedRuntime provisions the Windows runtime itself.
# For every SDK, with a fresh empty NANOSB_HOME:
#   1. NANOSB_OFFLINE=1  -> quickstart-managed must FAIL and install nothing
#   2. online            -> the SDK runs ensure-runtime.ps1, which downloads
#      nanosandbox-runtime-windows-amd64.zip (v<SDK version>, served from dist\ over
#      http://127.0.0.1), verifies it and unpacks it; quickstart-managed must PASS.
param([string[]]$Sdk = @('python', 'typescript', 'go', 'ruby', 'java', 'kotlin', 'dotnet', 'rust'), [int]$Port = 8766)
. "$PSScriptRoot\env.ps1"
$env:NANOSB_KIT_LOGS = "$Kit\logs\provision"
New-Item -ItemType Directory -Force $env:NANOSB_KIT_LOGS | Out-Null
Remove-Item Env:NANOSB_VERSION -ErrorAction SilentlyContinue   # the SDK pins its own version
Remove-Item Env:NANOSB_RUNTIME_BIN -ErrorAction SilentlyContinue
$env:NANOSB_RUNTIME_URL = "http://127.0.0.1:$Port"
$server = Start-Process python -ArgumentList @('-m', 'http.server', $Port, '--bind', '127.0.0.1', '--directory', "$Kit\dist") -PassThru -WindowStyle Hidden
$rows = @()
try {
  Start-Sleep -Seconds 2
  foreach ($s in $Sdk) {
    $h = "$Kit\prov\$s"
    Remove-Item -Recurse -Force $h -ErrorAction SilentlyContinue
    $env:NANOSB_KIT_HOME = $h
    $env:NANOSB_OFFLINE = '1'
    & powershell -NoProfile -ExecutionPolicy Bypass -File "$PSScriptRoot\run-$s.ps1" -Only quickstart-managed *> "$env:NANOSB_KIT_LOGS\$s-offline.out"
    $offlineRc = $LASTEXITCODE
    $offlineOk = ($offlineRc -ne 0) -and -not (Test-Path "$h\bin\nanosb-runtime.exe") -and
      ((Get-Content -Raw "$env:NANOSB_KIT_LOGS\$s-offline.out") -match 'NANOSB_OFFLINE')
    Remove-Item Env:NANOSB_OFFLINE
    & powershell -NoProfile -ExecutionPolicy Bypass -File "$PSScriptRoot\run-$s.ps1" -Only quickstart-managed *> "$env:NANOSB_KIT_LOGS\$s-online.out"
    $onlineRc = $LASTEXITCODE
    $installed = Test-Path "$h\bin\nanosb-runtime.exe"
    $rows += [pscustomobject]@{ Sdk = $s; OfflineRefused = $offlineOk; Installed = $installed; QuickstartExit = $onlineRc
      Result = $(if ($offlineOk -and $installed -and $onlineRc -eq 0) { 'PASS' } else { 'FAIL' }) }
    Remove-Item -Recurse -Force $h -ErrorAction SilentlyContinue
  }
} finally { Stop-Process -Id $server.Id -Force -ErrorAction SilentlyContinue }
$rows | Format-Table -AutoSize | Out-String | Write-Host
if ($rows | Where-Object Result -ne 'PASS') { exit 1 } else { exit 0 }
