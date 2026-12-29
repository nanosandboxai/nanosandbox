# Go SDK examples (built once with go build, then run, so the exit code is the example's).
param([string[]]$Only)
. "$PSScriptRoot\lib.ps1"
New-Item -ItemType Directory -Force "$Kit\bin" | Out-Null
Push-Location $Src
foreach ($ex in 'quickstart', 'docker') { & go build -o "$Kit\bin\go-$ex.exe" ".\sdk\go\examples\$ex"; if ($LASTEXITCODE) { Pop-Location; exit 1 } }
Pop-Location
$ok = Invoke-Sdk 'go' { param($ex, $sock) @("$Kit\bin\go-$ex.exe") + @($sock | Where-Object { $_ }) } $Only
if ($ok) { exit 0 } else { exit 1 }
