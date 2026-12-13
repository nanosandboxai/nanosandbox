# Run the repo's Windows live suites (cargo test --no-run, NANOSB_HARNESS_DIR) against the RELEASE install:
# nanosb.exe / nanosb-runtime.exe from <home>\bin, no other NANOSB_* overrides.
param([string[]]$Suites = @('windows_cli_live'), [string]$Filter = '', [string]$Skip = '')
$deps = $(if ($env:NANOSB_HARNESS_DIR) { $env:NANOSB_HARNESS_DIR } else { 'C:\dev\nanosandbox\target\debug\deps' })
. "$PSScriptRoot\clean-env.ps1"
$ErrorActionPreference = 'Continue'
$env:NANOSB_BIN = "$env:NANOSB_HOME\bin\nanosb.exe"
$env:NANOSB_RUNTIME_BIN = "$env:NANOSB_HOME\bin\nanosb-runtime.exe"
$env:NANOSB_TEST_DOCKER_IMAGE = 'ghcr.io/nanosandboxai/nanosandbox/claude-docker:5f7d67a'
foreach ($s in $Suites) {
  # The newest build of each suite (cargo test --no-run prints the exact names).
  $exe = Get-ChildItem "$deps\$s-*.exe" | Sort-Object LastWriteTime -Descending | Select-Object -First 1
  $log = "$Root\suite-$s.log"
  "=== $s ($($exe.Name)) NANOSB_BIN=$env:NANOSB_BIN"
  $a = @('--ignored', '--nocapture', '--test-threads=1'); if ($Filter) { $a = @($Filter) + $a }; if ($Skip) { $a += @('--skip', $Skip) }
  & $exe.FullName @a *> $log
  "EXIT_$s=$LASTEXITCODE"
  Get-Content $log | Select-String -Pattern '^test |test result|panicked|FAILED|^FAIL|^PASS|^ok ' | Select-Object -Last 40 | % { "  $_" }
}
