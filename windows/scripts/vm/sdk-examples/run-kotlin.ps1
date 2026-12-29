# Kotlin SDK examples (Gradle tasks exampleQuickstart / exampleDocker).
param([string[]]$Only)
. "$PSScriptRoot\lib.ps1"
$ok = Invoke-Sdk 'kotlin' { param($ex, $sock)
  $task = @{ quickstart = 'exampleQuickstart'; docker = 'exampleDocker' }[$ex]
  $a = @("$Src\sdk\kotlin\gradlew.bat", '-p', 'sdk\kotlin', '--no-daemon', '-q', $task)
  if ($sock) { $a += "--args=$sock" }
  $a } $Only
if ($ok) { exit 0 } else { exit 1 }
