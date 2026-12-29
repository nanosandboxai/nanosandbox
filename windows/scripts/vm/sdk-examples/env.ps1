# env.ps1 - toolchains and runtime for the nanosandbox SDK examples (dot-source it).
$Kit = $PSScriptRoot
$T = 'C:\dev\sdk-tools'
$env:PATH = @("$T\python", "$T\python\Scripts", "$T\node", "$T\go\bin", "$T\jdk\bin", "$T\maven\bin",
  "$T\dotnet", "$T\ruby\bin", "$env:USERPROFILE\.cargo\bin", 'C:\rust\bin', 'C:\llvm\bin', $env:PATH) -join ';'
$env:JAVA_HOME = "$T\jdk"
$env:DOTNET_ROOT = "$T\dotnet"
$env:DOTNET_CLI_TELEMETRY_OPTOUT = '1'
$env:DOTNET_NOLOGO = '1'
$env:DOTNET_SKIP_FIRST_TIME_EXPERIENCE = '1'
# The runtime the examples use: installed from nanosandbox-runtime-windows-amd64.zip by
# scripts\sdk\ensure-runtime.ps1 (see README.txt). ManagedRuntime finds
# %NANOSB_HOME%\bin\nanosb-runtime.exe; WHP support files and the exec agent sit next to it.
$env:NANOSB_HOME = $(if ($env:NANOSB_KIT_HOME) { $env:NANOSB_KIT_HOME } else { "$Kit\home" })
$env:CARGO_TARGET_DIR = "$Kit\cargo-target"
$Src = "$Kit\src"
