# TypeScript/Node SDK examples (node sdk\typescript\examples\*.mjs).
param([string[]]$Only)
. "$PSScriptRoot\lib.ps1"
$ok = Invoke-Sdk 'typescript' { param($ex, $sock) @('node', "sdk\typescript\examples\$ex.mjs") + @($sock | Where-Object { $_ }) } $Only
if ($ok) { exit 0 } else { exit 1 }
