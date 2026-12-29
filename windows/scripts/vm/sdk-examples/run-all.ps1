# run-all.ps1 - every SDK's examples against the Windows nanosandbox runtime.
#   powershell -NoProfile -ExecutionPolicy Bypass -File C:\dev\sdk-examples\run-all.ps1 [-Sdk python,go] [-Only quickstart-connect]
param([string[]]$Sdk = @('python', 'typescript', 'go', 'ruby', 'java', 'kotlin', 'dotnet', 'rust'), [string[]]$Only)
$summary = @()
foreach ($s in $Sdk) {
  $sw = [Diagnostics.Stopwatch]::StartNew()
  if ($Only) { & powershell -NoProfile -ExecutionPolicy Bypass -File "$PSScriptRoot\run-$s.ps1" -Only $Only }
  else { & powershell -NoProfile -ExecutionPolicy Bypass -File "$PSScriptRoot\run-$s.ps1" }
  $summary += [pscustomobject]@{ Sdk = $s; Result = $(if ($LASTEXITCODE -eq 0) { 'PASS' } else { 'FAIL' }); Seconds = [int]$sw.Elapsed.TotalSeconds }
}
$summary | Format-Table -AutoSize | Out-String | Write-Host
"logs: $PSScriptRoot\logs"
if ($summary | Where-Object Result -ne 'PASS') { exit 1 } else { exit 0 }
