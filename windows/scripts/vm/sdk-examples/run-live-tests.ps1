# run-live-tests.ps1 - each SDK's live microVM test suite (NANOSB_E2E=1) on Windows.
param([string[]]$Sdk = @('python', 'typescript', 'go', 'ruby', 'java', 'kotlin', 'dotnet'))
. "$PSScriptRoot\env.ps1"
$env:NANOSB_E2E = '1'
$logs = "$Kit\logs\live"
New-Item -ItemType Directory -Force $logs | Out-Null
$cmds = @{
  python     = @('python', '-m', 'unittest', '-v', 'sdk/python/tests/test_e2e.py')
  typescript = @('node', '--test', 'sdk/typescript/tests/e2e.test.mjs')
  go         = @('go', 'test', './sdk/go/e2e', '-run', 'TestLiveMicroVMSmoke', '-v', '-count=1')
  ruby       = @('ruby', '-I', 'sdk/ruby/lib', 'sdk/ruby/test/test_e2e.rb', '-v')
  java       = @('mvn.cmd', '-q', '-B', '-f', 'sdk/java/pom.xml', 'test', '-Dtest=E2ETest', '-Dsurefire.failIfNoSpecifiedTests=false')
  kotlin     = @("$Src\sdk\kotlin\gradlew.bat", '-p', 'sdk/kotlin', '--no-daemon', '-q', 'e2e')
  dotnet     = @('dotnet', 'test', 'sdk/dotnet', '--filter', 'E2ETest', '--logger', 'console;verbosity=normal')
}
$rows = @()
Push-Location $Src
foreach ($s in $Sdk) {
  $c = $cmds[$s]
  Write-Host "=== $s : $($c -join ' ')"
  $sw = [Diagnostics.Stopwatch]::StartNew()
  & $c[0] @($c | Select-Object -Skip 1) 2>&1 | ForEach-Object { "$_" } | Tee-Object "$logs\$s-e2e.log"
  $rc = $LASTEXITCODE
  $text = Get-Content -Raw "$logs\$s-e2e.log"
  if ($s -eq 'java') {   # mvn -q prints nothing on success: read the surefire report
    $text += Get-Content -Raw "$Src\sdk\java\target\surefire-reports\nanosandbox.E2ETest.txt" -ErrorAction SilentlyContinue
    Add-Content "$logs\$s-e2e.log" $text
  }
  # A skipped live test is a failure here (the helper must be found and used).
  $skipped = ($text -match '(?i)skipped[ =:]*[1-9]|[1-9]\d* skips|^SKIP|--- SKIP|Skipped: *[1-9]|skipped=[1-9]') -or ($text -notmatch '(?i)pass|ok|Tests run: *1')
  $rows += [pscustomobject]@{ Sdk = $s; Exit = $rc; Skipped = $skipped; Seconds = [int]$sw.Elapsed.TotalSeconds
    Result = $(if ($rc -eq 0 -and -not $skipped) { 'PASS' } else { 'FAIL' }) }
}
Pop-Location
$rows | Format-Table -AutoSize | Out-String | Write-Host
if ($rows | Where-Object Result -ne 'PASS') { exit 1 } else { exit 0 }
