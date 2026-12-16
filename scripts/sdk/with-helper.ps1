# with-helper.ps1 - run a command against a real nanosb-runtime on Windows.
#
# Starts `nanosb-runtime.exe serve --socket <temp>\helper.sock` with a private
# NANOSB_HOME (and, unless -WithDeps, an empty NANOSB_DEPS_DIR: on a machine
# without WHP the helper then offers lifecycle/handles/wait only), waits for
# the endpoint, runs the command with NANOSB_HELPER_SOCKET set, stops the
# helper and exits with the command's exit code. Used by SDK CI on
# windows-latest for each SDK's live-helper handshake test.
#
#   pwsh scripts/sdk/with-helper.ps1 [-Helper target\debug\nanosb-runtime.exe] -- python -m unittest ...
[CmdletBinding(PositionalBinding = $false)]
param(
  [string]$Helper = 'target\debug\nanosb-runtime.exe',
  [switch]$WithDeps,
  [Parameter(ValueFromRemainingArguments = $true)][string[]]$Command
)
$ErrorActionPreference = 'Stop'
if (-not $Command -or $Command.Count -eq 0) { throw 'usage: with-helper.ps1 [-Helper path] -- command args...' }
if ($Command[0] -eq '--') { $Command = @($Command | Select-Object -Skip 1) }

$dir = Join-Path ([IO.Path]::GetTempPath()) ("nsb-sdk-ci-" + [Guid]::NewGuid().ToString('N').Substring(0, 8))
New-Item -ItemType Directory -Force -Path $dir | Out-Null
$socket = Join-Path $dir 'helper.sock'
$env:NANOSB_HOME = Join-Path $dir 'home'
if (-not $WithDeps) {
  $env:NANOSB_DEPS_DIR = Join-Path $dir 'no-deps'
  New-Item -ItemType Directory -Force -Path $env:NANOSB_DEPS_DIR | Out-Null
}
$p = Start-Process -FilePath (Resolve-Path $Helper) -ArgumentList @('serve', '--socket', $socket) -PassThru -NoNewWindow
try {
  $deadline = (Get-Date).AddSeconds(30)
  while (-not (Test-Path -LiteralPath $socket)) {
    if ($p.HasExited) { throw "nanosb-runtime exited ($($p.ExitCode)) before serving $socket" }
    if ((Get-Date) -gt $deadline) { throw "nanosb-runtime never served $socket" }
    Start-Sleep -Milliseconds 100
  }
  $env:NANOSB_HELPER_SOCKET = $socket
  Write-Host "with-helper: NANOSB_HELPER_SOCKET=$socket"
  $exe = $Command[0]
  $rest = @()
  if ($Command.Count -gt 1) { $rest = $Command[1..($Command.Count - 1)] }
  & $exe @rest
  $rc = $LASTEXITCODE
} finally {
  if (-not $p.HasExited) { Stop-Process -Id $p.Id -Force -ErrorAction SilentlyContinue }
  Remove-Item -LiteralPath $dir -Recurse -Force -ErrorAction SilentlyContinue
}
exit $rc
