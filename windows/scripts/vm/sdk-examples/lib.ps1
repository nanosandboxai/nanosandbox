# lib.ps1 - shared functions for the run-*.ps1 scripts.
. "$PSScriptRoot\env.ps1"
$ErrorActionPreference = 'Continue'
$Logs = $(if ($env:NANOSB_KIT_LOGS) { $env:NANOSB_KIT_LOGS } else { "$Kit\logs" })
New-Item -ItemType Directory -Force $Logs | Out-Null

# Start nanosb-runtime.exe serve on a private endpoint; returns @{ Proc; Socket; Dir }.
function Start-Helper {
  $dir = Join-Path $env:TEMP ("nsb-ex-" + [Guid]::NewGuid().ToString('N').Substring(0, 8))
  New-Item -ItemType Directory -Force $dir | Out-Null
  $sock = Join-Path $dir 'helper.sock'
  $exe = Join-Path $env:NANOSB_HOME 'bin\nanosb-runtime.exe'
  $p = Start-Process -FilePath $exe -ArgumentList @('serve', '--socket', $sock) -PassThru -WindowStyle Hidden `
    -RedirectStandardError (Join-Path $dir 'helper.err.log')
  $deadline = (Get-Date).AddSeconds(30)
  while (-not (Test-Path -LiteralPath $sock)) {
    if ($p.HasExited) { throw "nanosb-runtime exited ($($p.ExitCode)); see $dir\helper.err.log" }
    if ((Get-Date) -gt $deadline) { throw "nanosb-runtime did not serve $sock" }
    Start-Sleep -Milliseconds 100
  }
  return @{ Proc = $p; Socket = $sock; Dir = $dir }
}

function Stop-Helper($h) {
  if ($h -and -not $h.Proc.HasExited) { Stop-Process -Id $h.Proc.Id -Force -ErrorAction SilentlyContinue }
  Start-Sleep -Milliseconds 300
  if ($h) { Remove-Item -LiteralPath $h.Dir -Recurse -Force -ErrorAction SilentlyContinue }
}

# Run one example; output goes to the console and logs\<name>.log. Returns $true on exit 0.
function Invoke-Example([string]$Name, [string]$Exe, [string[]]$ArgList) {
  $log = Join-Path $Logs "$Name.log"
  Write-Host "=== $Name : $Exe $($ArgList -join ' ')"
  Push-Location $Src
  try {
    $sw = [Diagnostics.Stopwatch]::StartNew()
    $global:LASTEXITCODE = $null
    try {
      & $Exe @ArgList 2>&1 | ForEach-Object { "$_" } | Tee-Object -FilePath $log | Out-Host
      $rc = $LASTEXITCODE
    } catch {
      "error: $($_.Exception.Message)" | Tee-Object -FilePath $log -Append | Out-Host
      $rc = 127
    }
    if ($null -eq $rc) { $rc = 127 }   # nothing ran
    $sw.Stop()
  } finally { Pop-Location }
  $line = "=== $Name : exit $rc in $([int]$sw.Elapsed.TotalSeconds) s"
  Add-Content -LiteralPath $log -Value $line
  Write-Host $line
  $script:Results += [pscustomobject]@{ Example = $Name; Exit = $rc; Seconds = [int]$sw.Elapsed.TotalSeconds }
  return ($rc -eq 0)
}

# The three runs every SDK does: quickstart against a running helper (connect),
# quickstart with ManagedRuntime (no socket: the SDK starts the helper), and the
# Docker example against a running helper. $Run is { param($example, $socket) -> @($exe, $args) }.
function Invoke-Sdk([string]$Lang, [scriptblock]$Run, [string[]]$Only) {
  $script:Results = @()
  $todo = if ($Only) { $Only } else { @('quickstart-connect', 'quickstart-managed', 'docker-connect') }
  $h = $null
  try {
    if ($todo | Where-Object { $_ -like '*-connect' }) { $h = Start-Helper }
    foreach ($t in $todo) {
      $example, $mode = $t -split '-'
      $sock = if ($mode -eq 'connect') { $h.Socket } else { $null }
      # @(): a one-element command must stay an array, not unroll to a string.
      $cmd = @(& $Run $example $sock)
      $null = Invoke-Example "$Lang-$t" $cmd[0] @($cmd | Select-Object -Skip 1)
    }
  } finally { Stop-Helper $h }
  $script:Results | Format-Table -AutoSize | Out-String | Write-Host
  $failed = @($script:Results | Where-Object { $_.Exit -ne 0 }).Count
  return [bool]($failed -eq 0)
}
