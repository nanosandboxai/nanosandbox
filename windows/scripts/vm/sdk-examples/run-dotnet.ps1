# C#/.NET SDK examples (dotnet run --project sdk\dotnet\examples\<Example>).
param([string[]]$Only)
. "$PSScriptRoot\lib.ps1"
Push-Location $Src
& dotnet build -v q sdk\dotnet\examples\Quickstart; & dotnet build -v q sdk\dotnet\examples\Docker; $rc = $LASTEXITCODE
Pop-Location
if ($rc) { exit 1 }
$ok = Invoke-Sdk 'dotnet' { param($ex, $sock)
  $proj = @{ quickstart = 'Quickstart'; docker = 'Docker' }[$ex]
  @('dotnet', 'run', '--no-build', '--project', "sdk\dotnet\examples\$proj", '--') + @($sock | Where-Object { $_ }) } $Only
if ($ok) { exit 0 } else { exit 1 }
