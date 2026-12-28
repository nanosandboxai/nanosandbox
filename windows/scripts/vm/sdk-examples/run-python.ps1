# Python SDK examples (python sdk\python\examples\*.py).
param([string[]]$Only)
. "$PSScriptRoot\lib.ps1"
$ok = Invoke-Sdk 'python' { param($ex, $sock) @('python', "sdk\python\examples\$ex.py") + @($sock | Where-Object { $_ }) } $Only
if ($ok) { exit 0 } else { exit 1 }
