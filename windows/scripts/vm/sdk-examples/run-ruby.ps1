# Ruby SDK examples (ruby -I sdk\ruby\lib sdk\ruby\examples\*.rb).
param([string[]]$Only)
. "$PSScriptRoot\lib.ps1"
$ok = Invoke-Sdk 'ruby' { param($ex, $sock) @('ruby', '-I', 'sdk\ruby\lib', "sdk\ruby\examples\$ex.rb") + @($sock | Where-Object { $_ }) } $Only
if ($ok) { exit 0 } else { exit 1 }
