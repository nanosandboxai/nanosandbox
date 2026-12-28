# Java SDK examples (compile the SDK once, then java <source file>).
param([string[]]$Only)
. "$PSScriptRoot\lib.ps1"
Push-Location $Src
& mvn.cmd -q -B -f sdk\java\pom.xml compile; $rc = $LASTEXITCODE
Pop-Location
if ($rc) { exit 1 }
$ok = Invoke-Sdk 'java' { param($ex, $sock)
  $file = @{ quickstart = 'Quickstart.java'; docker = 'Docker.java' }[$ex]
  @('java', '-cp', 'sdk\java\target\classes', "sdk\java\examples\$file") + @($sock | Where-Object { $_ }) } $Only
if ($ok) { exit 0 } else { exit 1 }
