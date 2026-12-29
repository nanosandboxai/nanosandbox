#!/usr/bin/env bash
# Run a cmd.exe command line on the Windows test VM in a chosen security
# context, with the MSVC + Rust environment loaded, and print:
#   CONTEXT=<user> <integrity level>
#   EXIT=<code>
#   <last N lines of output>
#
# Usage: vm-exec.sh [--as system|user|admin] [--tail N] [--dir 'C:\path'] [--timeout MIN] -- <command line>
#   system  NT AUTHORITY\SYSTEM via run-command (default; fastest)
#   user    nanosbadmin, limited token  -> Medium integrity, Administrators deny-only
#   admin   nanosbadmin, elevated token -> High integrity
# user/admin: SYSTEM performs an S4U logon (no password) and starts the process
# with the user's limited or elevated token (s4u-runner.cs).
# Needs vm-setup-users.ps1 to have run once. Full log: C:\dev\runs\<id>.log
set -euo pipefail
. "$(dirname "$0")/_common.sh"
AS=system; TAIL=40; DIR=${VM_DIR:-'C:\dev\nanosandbox'}; TIMEOUT=80
while [ $# -gt 0 ]; do
  case $1 in
    --as) AS=$2; shift 2 ;;
    --tail) TAIL=$2; shift 2 ;;
    --dir) DIR=$2; shift 2 ;;
    --timeout) TIMEOUT=$2; shift 2 ;;
    --) shift; break ;;
    *) break ;;
  esac
done
CMDLINE="$*"
[ -n "$CMDLINE" ] || { echo "usage: vm-exec.sh [--as system|user|admin] [--tail N] [--dir DIR] -- <command>" >&2; exit 2; }
case $AS in system|user|admin) ;; *) echo "bad --as: $AS" >&2; exit 2 ;; esac
ID="run-$(date +%s)-$$"
# The command line travels base64-encoded so no quoting layer can mangle it.
CMD64=$(printf '%s' "$CMDLINE" | base64 | tr -d '\n')
D=$(mktemp -d)
cat > "$D/exec.ps1" <<'EOF'
$ErrorActionPreference = 'Continue'
$cmdline = [Text.Encoding]::UTF8.GetString([Convert]::FromBase64String($cmd64))
New-Item -ItemType Directory -Force C:\dev\runs | Out-Null
$base = "C:\dev\runs\$id"
$vcvars = 'C:\Program Files (x86)\Microsoft Visual Studio\2022\BuildTools\VC\Auxiliary\Build\vcvars64.bat'
# Batch file run in the target context. Redirections are written prefix-style
# (`>file echo X`) so a trailing digit is never read as a handle number.
@(
  '@echo off',
  "call `"$vcvars`" >nul",
  'set RUSTUP_HOME=C:\rust\rustup',
  'set CARGO_HOME=C:\rust\cargo',
  'set PATH=C:\rust\cargo\bin;C:\Program Files\Git\cmd;C:\Program Files\LLVM\bin;%PATH%',
  'set CARGO_TERM_COLOR=never',
  "cd /d `"$dir`"",
  ">`"$base.ctx`" whoami",
  ">>`"$base.ctx`" whoami /groups",
  "call :run >`"$base.log`" 2>&1",
  ">`"$base.exit`" echo %ERRORLEVEL%",
  'exit /b',
  ':run',
  $cmdline,
  'exit /b %ERRORLEVEL%'
) | Set-Content -Encoding ASCII "$base.cmd"

if ($as -eq 'system') {
  cmd /c "`"$base.cmd`"" | Out-Null
} else {
  # S4U logon without a password, then CreateProcessAsUser (see s4u-runner.cs).
  $src = [Text.Encoding]::UTF8.GetString([Convert]::FromBase64String($runner64))
  if (-not ('S4URunner' -as [type])) { Add-Type -TypeDefinition $src -Language CSharp }
  try {
    $code = [S4URunner]::Run('nanosbadmin', ($as -eq 'admin'), "cmd.exe /c `"$base.cmd`"", $dir, $timeout * 60000)
    if ($code -eq -1) { "TIMEOUT after $timeout min (process terminated)" }
    elseif (-not (Test-Path "$base.exit")) { "RUNNER_EXIT=0x{0:X8} (process ended before the batch file finished)" -f $code }
  } catch { "S4U RUN FAILED: " + $_.Exception.InnerException.Message + " " + $_.Exception.Message }
}
$ctx = @(Get-Content "$base.ctx" -ErrorAction SilentlyContinue)
$user = if ($ctx.Count -gt 0) { $ctx[0].Trim() } else { '?' }
$lvl = ($ctx | Select-String 'Mandatory Label\\(\w+ \w+)' | Select-Object -First 1 | ForEach-Object { $_.Matches[0].Groups[1].Value })
"CONTEXT=$user $lvl"
"EXIT=" + ((Get-Content "$base.exit" -ErrorAction SilentlyContinue) -join '').Trim()
Get-Content "$base.log" -Tail $tail -ErrorAction SilentlyContinue
EOF
# Prepend the parameters as plain PowerShell assignments (quoted literals).
ps_quote() { printf "'%s'" "${1//\'/\'\'}"; }
{
  echo "\$id = $(ps_quote "$ID"); \$as = $(ps_quote "$AS"); \$dir = $(ps_quote "$DIR")"
  echo "\$cmd64 = '$CMD64'; \$tail = $TAIL; \$timeout = $TIMEOUT"
  echo "\$runner64 = '$(base64 < "$(dirname "$0")/s4u-runner.cs" | tr -d '\n')'"
  cat "$D/exec.ps1"
} > "$D/run.ps1"
vm_run_ps "$D/run.ps1"
rm -rf "$D"
