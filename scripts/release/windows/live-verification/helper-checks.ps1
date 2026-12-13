# The installed helper: hello (16 capabilities) and the Python SDK quickstarts.
. "$PSScriptRoot\clean-env.ps1"
$ErrorActionPreference = 'Continue'
$exe = "$env:NANOSB_HOME\bin\nanosb-runtime.exe"
"PS> nanosb pull alpine:latest"; & nanosb.exe pull alpine:latest 2>&1 | % { "  $_" }
$dir = "$Root\helper"; New-Item -ItemType Directory -Force $dir | Out-Null
$sock = "$dir\helper.sock"; Remove-Item -ErrorAction SilentlyContinue $sock
"PS> Start-Process nanosb-runtime.exe serve --socket $sock"
$p = Start-Process -FilePath $exe -ArgumentList @('serve', '--socket', $sock) -PassThru -WindowStyle Hidden -RedirectStandardError "$dir\helper.err.log"
$d = (Get-Date).AddSeconds(30); while (-not (Test-Path $sock) -and (Get-Date) -lt $d) { Start-Sleep -Milliseconds 200 }
$env:NANOSB_HELPER_SOCKET = $sock
$env:NSB_SDK_PY = 'C:\dev\sdk-examples\src\sdk\python'
"PS> python hello.py"
& 'C:\dev\sdk-tools\python\python.exe' -I "$PSScriptRoot\hello.py" 2>&1 | % { "  $_" }
"HELLO_EXIT=$LASTEXITCODE"
"PS> python caps-handles-ephemeral.py"
& 'C:\dev\sdk-tools\python\python.exe' -I "$PSScriptRoot\caps-handles-ephemeral.py" 2>&1 | % { "  $_" }
"CAPS_EXIT=$LASTEXITCODE"
Stop-Process -Id $p.Id -Force -ErrorAction SilentlyContinue
"--- helper.err.log (tail)"; Get-Content -Tail 5 "$dir\helper.err.log"
# Python SDK quickstarts (connect + ManagedRuntime) and the Docker example, against this install.
$env:NANOSB_KIT_HOME = $env:NANOSB_HOME
$env:NANOSB_KIT_LOGS = "$Root\sdk-logs"
"PS> run-python.ps1   (NANOSB_HOME=$env:NANOSB_HOME)"
& powershell.exe -NoProfile -ExecutionPolicy Bypass -File C:\dev\sdk-examples\run-python.ps1 2>&1 | % { "$_" }
"PYTHON_EXIT=$LASTEXITCODE"
