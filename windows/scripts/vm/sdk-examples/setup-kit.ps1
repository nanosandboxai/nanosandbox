# setup-kit.ps1 - (re)build the examples kit: SDK sources, runtime bundle, runtime install.
# Run as the normal user:  powershell -NoProfile -ExecutionPolicy Bypass -File C:\dev\sdk-examples\setup-kit.ps1
param(
  [string]$Repo = 'C:\dev\nanosandbox-sdk',
  [string]$DepsDir = 'C:\dev\vmm\deps',
  [string]$ExecAgent = 'C:\dev\guest-bin-sdk\exec-agent',
  [int]$Port = 8765
)
. "$PSScriptRoot\env.ps1"
$ErrorActionPreference = 'Stop'
# 1. SDK sources: a clone of the synced branch.
if (Test-Path "$Src\.git") { Push-Location $Src; git -c safe.directory='*' fetch -q $Repo HEAD; git reset -q --hard FETCH_HEAD; Pop-Location }
else { git -c safe.directory='*' clone -q $Repo $Src }
Write-Output "src: $(git -C $Src log --oneline -1)"
# 2. The Windows runtime bundle, as a release would publish it.
$dist = "$Kit\dist\v0.3.0"
New-Item -ItemType Directory -Force $dist | Out-Null
$out = & powershell -NoProfile -ExecutionPolicy Bypass -File "$Src\scripts\sdk\build-runtime-bundle.ps1" -Version 0.3.0 `
  -Helper "$Repo\target\debug\nanosb-runtime.exe" -DepsDir $DepsDir -ExecAgent $ExecAgent -Out $dist
$out
$sha = $out[-1]
# 3. Install it into NANOSB_HOME through the SDK provisioner, downloading over HTTP.
Remove-Item -Recurse -Force $env:NANOSB_HOME -ErrorAction SilentlyContinue
$server = Start-Process python -ArgumentList @('-m', 'http.server', $Port, '--bind', '127.0.0.1', '--directory', "$Kit\dist") -PassThru -WindowStyle Hidden
try {
  Start-Sleep -Seconds 2
  $env:NANOSB_VERSION = '0.3.0'
  $env:NANOSB_RUNTIME_URL = "http://127.0.0.1:$Port"
  $env:NANOSB_RUNTIME_SHA256 = $sha
  & powershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "$Src\scripts\sdk\ensure-runtime.ps1"
  if ($LASTEXITCODE) { throw "ensure-runtime.ps1 failed ($LASTEXITCODE)" }
} finally { Stop-Process -Id $server.Id -Force -ErrorAction SilentlyContinue }
Get-ChildItem "$env:NANOSB_HOME\bin" | Select-Object Name, Length | Format-Table -AutoSize | Out-String
Write-Output 'KIT_READY'
