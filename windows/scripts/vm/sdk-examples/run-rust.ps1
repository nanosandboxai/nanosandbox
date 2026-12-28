# Rust SDK examples (cargo examples of nanosandbox-sdk; needs the MSVC linker).
param([string[]]$Only)
. "$PSScriptRoot\lib.ps1"
if (-not (Get-Command link.exe -ErrorAction SilentlyContinue)) {
  # Load the MSVC build environment into this process.
  $vc = 'C:\Program Files (x86)\Microsoft Visual Studio\2022\BuildTools\VC\Auxiliary\Build\vcvars64.bat'
  cmd /c "`"$vc`" >nul && set" | ForEach-Object { if ($_ -match '^([^=]+)=(.*)$') { Set-Item -Path "env:$($matches[1])" -Value $matches[2] } }
}
Push-Location $Src
& cargo build -q -p nanosandbox-sdk --examples; $rc = $LASTEXITCODE
Pop-Location
if ($rc) { exit 1 }
$ok = Invoke-Sdk 'rust' { param($ex, $sock) @("$env:CARGO_TARGET_DIR\debug\examples\$ex.exe") + @($sock | Where-Object { $_ }) } $Only
if ($ok) { exit 0 } else { exit 1 }
