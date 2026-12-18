# WIN-68 live verification: the release install, every CLI command.
# Run as the normal user: powershell -NoProfile -ExecutionPolicy Bypass -File verify.ps1 [-Part install|cli|docker|uninstall|config-cwd]
param([string]$Part = 'cli')
. "$PSScriptRoot\clean-env.ps1"
$ErrorActionPreference = 'Continue'
$T = "$Root\transcript-$Part.txt"
$S = "$Root\summary-$Part.txt"
Remove-Item -ErrorAction SilentlyContinue $T, $S
$W = "$Root\work"
New-Item -ItemType Directory -Force $W | Out-Null
$Img = 'alpine:latest'
$Dkr = 'ghcr.io/nanosandboxai/nanosandbox/claude-docker:5f7d67a'

function Log([string]$s) { Add-Content -LiteralPath $T -Value $s -Encoding utf8 }
function Verdict([string]$id, [bool]$ok, [string]$why) {
  $v = if ($ok) { 'PASS' } else { 'FAIL' }
  Log "RESULT [$id] $v $why"; Add-Content -LiteralPath $S -Value "$v $id $why" -Encoding utf8
}
# Run nanosb.exe with args; capture combined output + exit code (with a timeout).
function Nsb([string[]]$A, [int]$Sec = 300, [string]$StdinText = $null) {
  $g = [guid]::NewGuid().ToString('N').Substring(0, 8); New-Item -ItemType Directory -Force "$W\io" | Out-Null
  $o = "$W\io\$g.o"; $e = "$W\io\$g.e"; $i = "$W\io\$g.i"
  $quoted = $A | ForEach-Object { if ($_ -match '[\s"]' -or $_ -eq '') { '"' + ($_ -replace '"', '\"') + '"' } else { $_ } }
  $sp = @{ FilePath = 'nanosb.exe'; ArgumentList = ($quoted -join ' '); NoNewWindow = $true; PassThru = $true
    RedirectStandardOutput = $o; RedirectStandardError = $e }
  if ($null -ne $StdinText) { Set-Content -LiteralPath $i -Value $StdinText -NoNewline -Encoding ascii; $sp.RedirectStandardInput = $i }
  else { Set-Content -LiteralPath $i -Value '' -NoNewline; $sp.RedirectStandardInput = $i }
  $p = Start-Process @sp
  $null = $p.Handle
  if (-not $p.WaitForExit($Sec * 1000)) { Stop-Process -Id $p.Id -Force; $p.WaitForExit(); $rc = 'TIMEOUT' } else { $rc = $p.ExitCode }
  $out = (Get-Content -Raw -LiteralPath $o) ; $err = (Get-Content -Raw -LiteralPath $e)
  if ($null -eq $out) { $out = '' }; if ($null -eq $err) { $err = '' }
  [pscustomobject]@{ Code = $rc; Out = $out; Err = $err; All = ($out + $err); Cmd = 'nanosb ' + ($quoted -join ' ') }
}
function Show($r, [int]$n = 12) {
  Log "PS> $($r.Cmd)"
  $lines = @(($r.All -split "`r?`n") | Where-Object { $_ -ne '' })
  if ($lines.Count -gt $n) { $lines = @($lines[0..($n - 3)]) + @('  [...]') + @($lines[-2..-1]) }
  foreach ($l in $lines) { Log "  $l" }
  Log "  (exit $($r.Code))"
}
# One step: run, show, assert exit code and a regex.
function Step([string]$id, [string[]]$A, [int]$Want = 0, [string]$Has = $null, [int]$Sec = 300, [int]$Lines = 12, [string]$In = $null) {
  $r = Nsb $A $Sec $In
  Show $r $Lines
  $ok = ("$($r.Code)" -eq "$Want") -and (-not $Has -or $r.All -match $Has)
  Verdict $id $ok "exit=$($r.Code) want=$Want$(if ($Has) { " match=/$Has/" })"
  return $r
}
function Rows { $j = (Nsb @('--format', 'json', 'ps', '-a') 60).Out; if ($j.Trim()) { $x = $j | ConvertFrom-Json; foreach ($i in $x) { $i } } }
function Row([string]$n) { Rows | Where-Object { $_.name -eq $n } | Select-Object -First 1 }
function WaitStatus([string]$n, [string]$st, [int]$sec = 120) {
  $d = (Get-Date).AddSeconds($sec)
  while ((Get-Date) -lt $d) { $r = Row $n; if ($r -and $r.status -eq $st) { return $r }; Start-Sleep 2 }
  return (Row $n)
}
function WaitText([string]$n, [string]$re, [int]$sec = 120) {
  $d = (Get-Date).AddSeconds($sec)
  while ((Get-Date) -lt $d) { $r = Nsb @('logs', $n) 30; if ($r.Out -match $re) { return $true }; Start-Sleep 2 }
  return $false
}
function Http([string]$url) { try { $c = (Invoke-WebRequest -UseBasicParsing -TimeoutSec 5 $url).Content; if ($c -is [byte[]]) { [Text.Encoding]::ASCII.GetString($c) } else { "$c" } } catch { $null } }
function Section([string]$s) { Log ''; Log "===== $s =====" }

Log "verify.ps1 part=$Part started $((Get-Date).ToUniversalTime().ToString('o'))"
Log "whoami: $(whoami)  integrity: $((whoami /groups | Select-String 'Mandatory Label\\(\w+ \w+)').Matches[0].Groups[1].Value)"
$os = Get-CimInstance Win32_OperatingSystem
Log "OS: $($os.Caption) build $($os.BuildNumber)"
Log "NANOSB_* env: $((Get-ChildItem env: | Where-Object Name -like 'NANOSB_*' | ForEach-Object { "$($_.Name)=$($_.Value)" }) -join '; ')"
Log "PATH: $env:Path"

if ($Part -eq 'install') {
  Section 'install.ps1'
  $zip = "$Root\dl\nanosb-windows-amd64.zip"
  $h = (Get-FileHash -Algorithm SHA256 $zip).Hash.ToLower()
  $pub = ((Get-Content "$Root\dl\nanosb-windows-amd64.zip.sha256") -split '\s+')[0]
  Log "PS> (Get-FileHash -Algorithm SHA256 nanosb-windows-amd64.zip).Hash  -> $h"
  Log "PS> Get-Content nanosb-windows-amd64.zip.sha256                     -> $pub"
  Verdict 'install-sha256' ($h -eq $pub) 'zip hash equals the published .sha256'
  if (Test-Path $env:NANOSB_HOME) { Remove-Item -Recurse -Force $env:NANOSB_HOME }
  $userPathBefore = [Environment]::GetEnvironmentVariable('Path', 'User')
  Log "PS> powershell -ExecutionPolicy Bypass -File install.ps1 -Source .\nanosb-windows-amd64.zip -NoPath   (NANOSB_HOME=$env:NANOSB_HOME)"
  $out = & powershell.exe -NoProfile -ExecutionPolicy Bypass -File "$Root\dl\install.ps1" -Source $zip -NoPath 2>&1 | ForEach-Object { "$_" }
  $rc = $LASTEXITCODE
  foreach ($l in $out) { Log "  $l" }; Log "  (exit $rc)"
  $txt = $out -join "`n"
  Verdict 'install-ps1' ($rc -eq 0 -and $txt -match 'installed 9 files' -and $txt -match 'machine is ready') "exit=$rc"
  $rec = Get-Content -Raw "$env:NANOSB_HOME\install.json" | ConvertFrom-Json
  Log "install.json: files=$($rec.files -join ',') added_path=$($rec.added_path) created_home=$($rec.created_home)"
  Verdict 'install-record' ($rec.files.Count -eq 9 -and -not $rec.added_path -and $rec.created_home) 'install.json lists 9 files, no PATH change (-NoPath)'
  Verdict 'install-nopath' ([Environment]::GetEnvironmentVariable('Path', 'User') -eq $userPathBefore) 'user PATH untouched with -NoPath'
  $cmd = (Get-Command nanosb.exe).Source
  Log "PS> (Get-Command nanosb).Source -> $cmd"
  Verdict 'install-onpath' ($cmd -eq "$env:NANOSB_HOME\bin\nanosb.exe") 'nanosb resolves to the release install only'
  Get-ChildItem "$env:NANOSB_HOME\bin" | ForEach-Object { Log ("  {0,-28} {1,10}" -f $_.Name, $_.Length) }

  Section 'nanosb-win-setup check'
  $o = & nanosb-win-setup.exe check 2>&1 | ForEach-Object { "$_" }; $rc = $LASTEXITCODE
  Log 'PS> nanosb-win-setup check'; foreach ($l in $o) { Log "  $l" }; Log "  (exit $rc)"
  Verdict 'win-setup-check' ($rc -eq 0) "exit=$rc"
  $o = & nanosb-win-setup.exe check --json --deps "$env:NANOSB_HOME\bin" --home $env:NANOSB_HOME 2>&1 | ForEach-Object { "$_" }; $rc = $LASTEXITCODE
  $j = ($o -join "`n") | ConvertFrom-Json
  Log "PS> nanosb-win-setup check --json --deps <home>\bin --home <home>"
  foreach ($c in $j.checks) { Log "  $($c.id): $($c.status) - $($c.detail)" }
  Verdict 'win-setup-check-json' ($rc -eq 0 -and -not @($j.checks | Where-Object status -eq 'fail')) "exit=$rc checks=$($j.checks.Count)"
}

if ($Part -eq 'cli') {
  foreach ($x in @(Rows | Where-Object { $_.name -like 'v-*' })) { Nsb @('rm', '-f', $x.name) | Out-Null }
  Section 'version, help, doctor'
  Step 'version' @('--version') 0 '^nanosb \d' | Out-Null
  $r = Step 'help' @('--help') 0 'Usage' -Lines 60
  $missing = @('supervise','logs','attach','apply','restart','describe','pull','images','run','exec','ps','stop','pause','resume','rm','doctor','capacity','cleanup','sessions','cache','projects','projects-forget','gc') | Where-Object { $r.Out -notmatch "(?m)^\s+$([regex]::Escape($_))\s" }
  $flags = @('--format','--verbose','--project','--config','--sandbox','--cpus','--memory','--timeout','--disk','--max-pids','--permissions','--env','--env-file','--resume','--session') | Where-Object { $r.Out -notmatch [regex]::Escape($_) }
  Verdict 'help-lists-all' (-not $missing -and -not $flags) "missing commands: $missing; missing flags: $flags"
  Step 'doctor' @('doctor') 0 'Ready to run sandboxes\.' -Lines 30 | Out-Null
  $r = Step 'doctor-json' @('--format', 'json', 'doctor') 0 '"ok":\s*true' -Lines 4
  Step 'help-delete-alias' @('delete', '--help') 0 'Remove a sandbox' -Lines 4 | Out-Null

  Section 'pull, images'
  Step 'pull' @('pull', $Img) 0 'Pulled' -Sec 600 | Out-Null
  Step 'pull-json' @('--format', 'json', 'pull', $Img) 0 '\{' -Lines 4 | Out-Null
  Step 'pull-bad-ref' @('pull', 'docker.io/library/does-not-exist-nanosb:0') 1 | Out-Null
  Step 'images' @('images') 0 'library/alpine' | Out-Null
  Step 'images-json' @('--format', 'json', 'images') 0 'library/alpine' -Lines 4 | Out-Null

  Section 'run (foreground), exit codes, -v, resources, env'
  Step 'run-fg' @('run', '-f', '--name', 'v-fg', $Img, 'echo', 'hello-from-windows') 0 'hello-from-windows' | Out-Null
  Step 'run-exit-code' @('run', '--name', 'v-exit7', $Img, 'sh', '-c', 'exit 7') 7 | Out-Null
  $row = Row 'v-exit7'; Log "ps row: $($row | ConvertTo-Json -Compress)"
  Verdict 'run-exit-recorded' ($row.status -eq 'Stopped' -and $row.exit_code -eq 7) "status=$($row.status) exit_code=$($row.exit_code)"
  Step 'run-json' @('--format', 'json', 'run', '--name', 'v-json', $Img, 'sh', '-c', 'echo json-out; exit 3') 3 '"exit_code":\s*3' | Out-Null
  $r = Step 'run-verbose' @('-v', 'run', '--name', 'v-verbose', $Img, 'true') 0 'finished'
  Step 'run-resources' @('run', '-f', '--name', 'v-res', '--cpus', '3', '--memory', '1536', '--disk', '3000', '--max-pids', '64', '--timeout', '120', $Img, 'sh', '-c', 'echo nproc=$(nproc) mem=$(awk ''/MemTotal/{print int($2/1024)}'' /proc/meminfo) disk=$(df -m / | awk ''NR==2{print $2}'') pids=$(cat /sys/fs/cgroup/nanosb/pids.max)') 0 'nproc=3 mem=1[2-5]\d\d disk=(2[5-9]|30)\d\d pids=64' | Out-Null
  Step 'run-user' @('run', '-f', '--name', 'v-user', '--user', '1234:1234', '--home', '/home/u1', '--workdir', '/tmp', $Img, 'sh', '-c', 'echo id=$(id -u):$(id -g) home=$HOME pwd=$(pwd)') 0 'id=1234:1234 home=/home/u1 pwd=/tmp' | Out-Null
  Step 'run-as-root' @('run', '-f', '--name', 'v-root', '--run-as-root', $Img, 'id', '-u') 0 '(?m)^0\s*$' | Out-Null
  Set-Content -LiteralPath "$W\my vars.env" -Value "A=1`n# comment`nB=two words" -Encoding ascii
  Step 'run-env' @('run', '-f', '--name', 'v-env', '-e', 'X=y', '--env', 'Z=last', '--env-file', "$W\my vars.env", $Img, 'sh', '-c', 'echo X=$X Z=$Z A=$A B=$B') 0 'X=y Z=last A=1 B=two words' | Out-Null
  Step 'run-env-file-missing' @('run', '--name', 'v-envx', '--env-file', 'C:\no\such file.env', $Img, 'true') 1 | Out-Null

  Section 'detached lifecycle: run -d, ps, describe, logs, exec, pause, resume, stop, restart, rm'
  Step 'run-detached' @('run', '-d', '--exec', '--name', 'v-life', '--cpus', '2', '--memory', '1024', $Img, 'sh', '-c', 'i=0; while true; do echo tick$i; i=$((i+1)); sleep 1; done') 0 '^v-life' | Out-Null
  $row = WaitStatus 'v-life' 'Running' 60
  Step 'ps' @('ps') 0 'v-life.*Running' | Out-Null
  Step 'ps-json' @('--format', 'json', 'ps') 0 '"name":\s*"v-life"' -Lines 4 | Out-Null
  Step 'ps-all' @('ps', '-a') 0 'v-exit7' -Lines 20 | Out-Null
  Step 'describe' @('describe', 'v-life') 0 'State:\s+Running[\s\S]*CPUs:\s+2[\s\S]*Memory:\s+1024 MB' -Lines 30 | Out-Null
  Step 'describe-missing' @('describe', 'no-such-sandbox-x') 1 | Out-Null
  $null = WaitText 'v-life' 'tick3' 60
  Step 'logs' @('logs', 'v-life') 0 'tick3' -Lines 6 | Out-Null
  $r = Step 'logs-tail' @('logs', 'v-life', '--tail', '6') 0 'tick'
  Verdict 'logs-tail-bytes' ($r.Out.Length -le 6) "len=$($r.Out.Length)"
  $r = Nsb @('logs', '-f', 'v-life') 6
  Show $r 4
  $ticks = @([regex]::Matches($r.Out, 'tick\d+')).Count
  Verdict 'logs-follow' ($r.Code -eq 'TIMEOUT' -and $ticks -ge 5) "followed until killed after 6 s, $ticks tick lines"
  Step 'exec' @('exec', 'v-life', '--', 'sh', '-c', 'echo out; echo err 1>&2; exit 5') 5 'out[\s\S]*err' | Out-Null
  Step 'exec-shell' @('exec', '--shell', 'v-life', '--', 'echo', '$((6*7))') 0 '42' | Out-Null
  Step 'exec-follow' @('exec', '-f', 'v-life', '--', 'sh', '-c', 'echo s1; sleep 1; echo s2') 0 's1[\s\S]*s2' | Out-Null
  Step 'exec-tty' @('exec', '-t', 'v-life', '--', 'sh', '-c', 'tty; read x; echo got-$x') 0 '/dev/pts/[\s\S]*got-abc' -In "abc`n" | Out-Null
  Step 'pause' @('pause', 'v-life') 0 'Paused' | Out-Null
  $row = Row 'v-life'; Log "ps status after pause: $($row.status)"
  Start-Sleep 2; $a = ([regex]::Matches((Nsb @('logs', 'v-life')).Out, 'tick\d+')).Count; Start-Sleep 4; $b = ([regex]::Matches((Nsb @('logs', 'v-life')).Out, 'tick\d+')).Count
  Verdict 'pause-freezes' ($a -eq $b -and $a -gt 0) "ticks $a -> $b over 4 s (ps keeps listing it as $($row.status); there is no Paused status on any platform)"
  Step 'resume' @('resume', 'v-life') 0 'Resumed' | Out-Null
  Step 'exec-after-resume' @('exec', 'v-life', '--', 'echo', 'after-resume') 0 'after-resume' | Out-Null
  Step 'rm-running-refused' @('rm', 'v-life') 1 '-f' | Out-Null
  Step 'stop' @('stop', 'v-life') 0 | Out-Null
  $row = WaitStatus 'v-life' 'Stopped' 60
  Verdict 'stop-records-0' ($row.status -eq 'Stopped' -and $row.exit_code -eq 0) "status=$($row.status) exit_code=$($row.exit_code)"
  Step 'exec-stopped' @('exec', 'v-life', '--', 'true') 1 'not running' | Out-Null
  Step 'restart' @('restart', 'v-life') 0 'Restarted' | Out-Null
  $row = WaitStatus 'v-life' 'Running' 60
  Step 'describe-after-restart' @('describe', 'v-life') 0 'State:\s+Running' -Lines 4 | Out-Null
  Step 'rm-force' @('rm', '-f', 'v-life') 0 | Out-Null
  Verdict 'rm-gone' (-not (Row 'v-life')) 'not listed by ps -a'
  Step 'run-detached-2' @('run', '-d', '--name', 'v-del', $Img, 'sleep', '1000') 0 | Out-Null
  $null = WaitStatus 'v-del' 'Running' 60
  Step 'delete-alias' @('delete', '-f', 'v-del') 0 | Out-Null
  Verdict 'delete-gone' (-not (Row 'v-del')) 'not listed by ps -a'

  Section 'attach'
  Step 'run-attach-target' @('run', '-d', '--name', 'v-att', $Img, 'sh', '-c', 'echo attach-ready; while read l; do echo got:$l; test $l = bye && exit 4; done') 0 | Out-Null
  $null = WaitStatus 'v-att' 'Running' 60
  Step 'attach' @('attach', 'v-att') 0 'got:hello' -Sec 60 -In "hello`nbye`n" | Out-Null
  $row = WaitStatus 'v-att' 'Stopped' 60
  Verdict 'attach-exit-recorded' ($row.exit_code -eq 4) "status=$($row.status) exit_code=$($row.exit_code)"
  Step 'attach-stopped' @('attach', 'v-att') 1 'not running' | Out-Null

  Section 'networking: -p publish (TCP), outbound, DNS'
  Step 'run-publish' @('run', '-d', '--exec', '--name', 'v-port', '-p', '18087:8080', $Img, 'sh', '-c', 'while true; do printf ''HTTP/1.0 200 OK\r\n\r\nhello-port\n'' | nc -l -p 8080; done') 0 | Out-Null
  $null = WaitStatus 'v-port' 'Running' 60
  $body = $null; $d = (Get-Date).AddSeconds(60); while (-not $body -and (Get-Date) -lt $d) { $body = Http 'http://127.0.0.1:18087/'; if (-not $body) { Start-Sleep 2 } }
  Log "PS> Invoke-WebRequest http://127.0.0.1:18087/ -> $body"
  Verdict 'publish-tcp' ($body -match 'hello-port') 'host 127.0.0.1:18087 -> guest :8080'
  Step 'dns-and-outbound' @('exec', 'v-port', '--', 'sh', '-c', 'nslookup example.com; wget -qO- https://example.com | head -c 200') 0 'Address[\s\S]*Example Domain' -Lines 14 | Out-Null
  Step 'rm-port' @('rm', '-f', 'v-port') 0 | Out-Null

  Section 'apply: sandbox.yml with bind (rw), read-only bind, volume'
  $ad = "$W\apply proj"; Remove-Item -Recurse -Force -ErrorAction SilentlyContinue $ad
  New-Item -ItemType Directory -Force "$ad\host share", "$ad\ro data" | Out-Null
  Set-Content "$ad\host share\in.txt" 'from-host' -Encoding ascii; Set-Content "$ad\ro data\ro.txt" 'read-only' -Encoding ascii
  $share = ("$ad\host share" -replace '\\', '/')
  $y = @"
sandboxes:
  v-apa:
    image: $Img
    cpus: 2
    memory: 1024
    env:
      INLINE: v1
    mounts:
      - host: '$share'
        container: /share
      - host: 'ro data'
        container: /ro
        readonly: true
  v-apb:
    image: $Img
    memory: 1024
"@
  Set-Content "$ad\sandbox.yml" $y -Encoding utf8
  Log "sandbox.yml:"; foreach ($l in ($y -split "`n")) { Log "  | $l" }
  Step 'apply-dry-run' @('--format', 'json', 'apply', '-f', "$ad\sandbox.yml", '--dry-run') 0 '"action":\s*"created"[\s\S]*"name":\s*"v-apa"' -Lines 6 | Out-Null
  Verdict 'apply-dry-run-no-change' (-not (Row 'v-apa')) 'nothing created'
  Step 'apply' @('apply', '-f', $ad) 0 'created' -Sec 300 | Out-Null
  $null = WaitStatus 'v-apa' 'Running' 90; $null = WaitStatus 'v-apb' 'Running' 90
  Step 'bind-rw' @('exec', 'v-apa', '--', 'sh', '-c', 'cat /share/in.txt; echo $INLINE; echo guest-wrote > /share/out.txt') 0 'from-host[\s\S]*v1' | Out-Null
  $hostSees = (Get-Content -Raw -ErrorAction SilentlyContinue "$ad\host share\out.txt")
  Log "PS> Get-Content '$ad\host share\out.txt' -> $hostSees"
  Verdict 'bind-rw-host-sees' ($hostSees -match 'guest-wrote') 'guest write lands on NTFS'
  Step 'bind-ro' @('exec', 'v-apa', '--', 'sh', '-c', 'cat /ro/ro.txt; echo x > /ro/new.txt') 1 'read-only[\s\S]*Read-only file system' | Out-Null
  Verdict 'bind-ro-host-unchanged' (-not (Test-Path "$ad\ro data\new.txt")) 'no file appeared on the host'
  Step 'apply-unchanged' @('apply', '-f', "$ad\sandbox.yml") 0 'unchanged' | Out-Null
  Step 'apply-force-one' @('--format', 'json', 'apply', '-f', "$ad\sandbox.yml", '--force', '--sandbox', 'v-apa') 0 'recreated' -Sec 300 | Out-Null
  $null = WaitStatus 'v-apa' 'Running' 90
  ($y -replace '(?ms)^  v-apb:.*', '') -replace 'cpus: 2', 'cpus: 3' | Set-Content "$ad\sandbox.yml" -Encoding utf8
  Step 'apply-prune' @('--format', 'json', 'apply', '-f', "$ad\sandbox.yml", '--prune') 0 'recreated' -Sec 300 | Out-Null
  $null = WaitStatus 'v-apa' 'Running' 90
  Step 'describe-applied' @('describe', 'v-apa') 0 'CPUs:\s+3[\s\S]*/share' -Lines 30 | Out-Null
  $d = (Get-Date).AddSeconds(60); while ((Row 'v-apb') -and (Get-Date) -lt $d) { Start-Sleep 2 }
  Verdict 'apply-pruned' (-not (Row 'v-apb')) 'v-apb removed by --prune'
  Step 'apply-missing-file' @('apply', '-f', 'C:\no such\sandbox.yml') 1 | Out-Null
  Step 'rm-apa' @('rm', '-f', 'v-apa') 0 | Out-Null

  Section 'supervise'
  $spec = "$W\spec.json"
  '{"image":"' + $Img + '","memory_mb":1024,"command":"sh","command_args":["-c","echo supervised-up; sleep 100000"]}' | Set-Content $spec -Encoding ascii
  Log "spec.json: $(Get-Content -Raw $spec)"
  $r = Step 'supervise' @('supervise', '--name', 'v-sup', '--spec', $spec) 0 '^\d+'
  $null = WaitStatus 'v-sup' 'Running' 90
  Verdict 'supervise-console' (WaitText 'v-sup' 'supervised-up' 60) 'logs show supervised-up'
  Step 'capacity' @('capacity') 0 'v-sup' -Lines 20 | Out-Null
  Step 'capacity-json' @('--format', 'json', 'capacity') 0 'v-sup' -Lines 4 | Out-Null
  Step 'stop-sup' @('stop', 'v-sup') 0 | Out-Null
  $r = Nsb @('supervise', '--foreground', '--name', 'v-supf', '--spec', $spec) 25
  Show $r 4
  Verdict 'supervise-foreground' ($r.Code -eq 'TIMEOUT' -and $r.Out -match '^\d+') 'prints the pid and keeps running in the foreground (stopped by the harness after 25 s)'
  Nsb @('rm', '-f', 'v-supf') | Out-Null; Nsb @('rm', '-f', 'v-sup') | Out-Null

  Section 'projects, sessions, cleanup, gc, cache'
  $pd = "$W\proj-a"; Remove-Item -Recurse -Force -ErrorAction SilentlyContinue $pd; New-Item -ItemType Directory -Force $pd | Out-Null
  Push-Location $pd; git init -q; git -c user.name=t -c user.email=t@t commit -q --allow-empty -m init; Pop-Location
  Step 'projects' @('projects') 0 -Lines 10 | Out-Null
  Step 'sessions' @('sessions', '--project', $pd) 0 -Lines 10 | Out-Null
  Step 'cleanup-dry-run' @('cleanup', '--project', $pd, '--dry-run') 0 -Lines 10 | Out-Null
  Step 'cleanup' @('cleanup', '--project', $pd) 0 -Lines 10 | Out-Null
  Step 'projects-forget-unknown' @('projects-forget', "$W\not-registered") 0 'was not in the registry' -Lines 6 | Out-Null
  Step 'run-dead-for-gc' @('run', '--name', 'v-gc', $Img, 'true') 0 | Out-Null
  Verdict 'gc-dir-present' (Test-Path "$env:NANOSB_HOME\sandboxes\v-gc") 'dead sandbox dir exists before gc'
  Step 'gc-dry-run' @('gc', '--dry-run') 0 'dry-run' -Lines 10 | Out-Null
  Verdict 'gc-dry-run-keeps' (Test-Path "$env:NANOSB_HOME\sandboxes\v-gc") 'dry-run removed nothing'
  Step 'gc' @('gc') 0 '1 supervisor dir' -Lines 10 | Out-Null
  Verdict 'gc-removed-dead-dirs' (-not (Test-Path "$env:NANOSB_HOME\sandboxes\v-gc")) 'dead sandbox dir v-gc removed'
  Step 'cache-prune' @('cache', 'prune') 0 -Lines 6 | Out-Null
  Step 'ps-final' @('ps', '-a') 0 -Lines 20 | Out-Null
}

if ($Part -eq 'docker') {
  Section 'Docker in the sandbox (Tier 1 + bridge)'
  $dd = "$W\docker"; New-Item -ItemType Directory -Force $dd | Out-Null
  $y = "sandboxes:`n  v-dkr:`n    image: $Dkr`n    memory: 4096`n    cpus: 2`n    docker:`n      enabled: true`n"
  Set-Content "$dd\sandbox.yml" $y -Encoding utf8
  Log 'sandbox.yml:'; foreach ($l in ($y -split "`n")) { Log "  | $l" }
  Step 'docker-pull' @('pull', $Dkr) 0 'Pulled' -Sec 1200 | Out-Null
  Step 'docker-apply' @('apply', '-f', $dd) 0 'created' -Sec 600 | Out-Null
  $null = WaitStatus 'v-dkr' 'Running' 300
  $d = (Get-Date).AddSeconds(300); $r = $null
  while ((Get-Date) -lt $d) { $r = Nsb @('describe', 'v-dkr'); if ($r.Out -match 'docker: ready') { break }; Start-Sleep 5 }
  Show $r 30
  Verdict 'docker-ready' ($r.Out -match 'docker: ready') 'describe reports docker: ready'
  Step 'docker-tier1' @('exec', 'v-dkr', '--', 'sh', '-c', 'docker info --format {{.ServerVersion}} && docker run --rm --network host alpine:3.19 echo from-docker-host-net') 0 'from-docker-host-net' -Sec 600 | Out-Null
  Step 'docker-hello-world' @('exec', 'v-dkr', '--', 'docker', 'run', '--rm', 'hello-world') 0 'Hello from Docker' -Sec 600 | Out-Null
  Step 'docker-tier1-no-bridge' @('exec', 'v-dkr', '--', 'docker', 'network', 'inspect', 'bridge') 1 'network bridge not found' | Out-Null
  # Bridge mode (docker_bridge): docker.network: bridge.
  $bd = "$W\docker-bridge"; New-Item -ItemType Directory -Force $bd | Out-Null
  $yb = "sandboxes:`n  v-dkb:`n    image: $Dkr`n    memory: 4096`n    cpus: 2`n    docker:`n      enabled: true`n      network: bridge`n"
  Set-Content "$bd\sandbox.yml" $yb -Encoding utf8
  Log 'sandbox.yml:'; foreach ($l in ($yb -split "`n")) { Log "  | $l" }
  Step 'docker-bridge-apply' @('apply', '-f', $bd) 0 'created' -Sec 600 | Out-Null
  $null = WaitStatus 'v-dkb' 'Running' 300
  $d = (Get-Date).AddSeconds(300); $r = $null
  while ((Get-Date) -lt $d) { $r = Nsb @('describe', 'v-dkb'); if ($r.Out -match 'docker: ready') { break }; Start-Sleep 5 }
  Show $r 8
  Verdict 'docker-bridge-ready' ($r.Out -match 'docker: ready') 'describe reports docker: ready'
  Step 'docker-bridge' @('exec', 'v-dkb', '--', 'sh', '-c', 'docker network inspect bridge --format {{.Driver}} && docker run --rm alpine:3.19 sh -c "ip -4 addr show eth0; wget -qO- http://example.com" | grep -E "inet |Example Domain"') 0 'bridge[\s\S]*inet 172\.[\s\S]*Example Domain' -Sec 600 -Lines 10 | Out-Null
  Step 'docker-bridge-publish' @('exec', 'v-dkb', '--', 'sh', '-c', 'docker run -d --name web -p 9090:80 busybox:latest sh -c "mkdir -p /w; echo from-bridge-publish > /w/index.html; httpd -f -p 80 -h /w" >/dev/null && sleep 3 && curl -s http://127.0.0.1:9090/index.html; docker rm -f web >/dev/null') 0 'from-bridge-publish' -Sec 300 | Out-Null
  Step 'docker-bridge-rm' @('rm', '-f', 'v-dkb') 0 -Sec 180 | Out-Null
  Step 'docker-ps' @('ps') 0 'v-dkr' | Out-Null
  Step 'docker-stop' @('stop', 'v-dkr') 0 -Sec 180 | Out-Null
  $row = WaitStatus 'v-dkr' 'Stopped' 120
  Verdict 'docker-stop-records-0' ($row.exit_code -eq 0) "status=$($row.status) exit_code=$($row.exit_code)"
  Step 'docker-rm' @('rm', '-f', 'v-dkr') 0 | Out-Null
}

if ($Part -eq 'uninstall') {
  Section 'uninstall.ps1 (-NoPath install), then install/uninstall with the PATH'
  Step 'uninstall-pre-ps' @('ps', '-a') 0 | Out-Null
  $before = [Environment]::GetEnvironmentVariable('Path', 'User')
  Log 'PS> powershell -ExecutionPolicy Bypass -File uninstall.ps1'
  $out = & powershell.exe -NoProfile -ExecutionPolicy Bypass -File "$Root\dl\uninstall.ps1" 2>&1 | ForEach-Object { "$_" }; $rc = $LASTEXITCODE
  foreach ($l in $out) { Log "  $l" }; Log "  (exit $rc)"
  $binLeft = @(Get-ChildItem -ErrorAction SilentlyContinue "$env:NANOSB_HOME\bin")
  Verdict 'uninstall' ($rc -eq 0 -and -not $binLeft -and -not (Test-Path "$env:NANOSB_HOME\install.json")) "exit=$rc, bin files left: $($binLeft.Count)"
  $kept = @(Get-ChildItem -Force -ErrorAction SilentlyContinue $env:NANOSB_HOME | Where-Object { $_.Name -ne 'bin' } | ForEach-Object Name)
  Log "home after uninstall: $($kept -join ', ')"
  Verdict 'uninstall-keeps-data' ($kept.Count -gt 1) 'home with images/sandboxes kept without -RemoveData'
  Verdict 'uninstall-path-untouched' ([Environment]::GetEnvironmentVariable('Path', 'User') -eq $before) 'user PATH unchanged'
  # Second home: the default install that edits the user PATH, then uninstall -RemoveData restores it byte for byte.
  $env:NANOSB_HOME = "$Root\home2"
  if (Test-Path $env:NANOSB_HOME) { Remove-Item -Recurse -Force $env:NANOSB_HOME }
  Log "PS> powershell -ExecutionPolicy Bypass -File install.ps1 -Source .\nanosb-windows-amd64.zip   (NANOSB_HOME=$env:NANOSB_HOME)"
  $out = & powershell.exe -NoProfile -ExecutionPolicy Bypass -File "$Root\dl\install.ps1" -Source "$Root\dl\nanosb-windows-amd64.zip" 2>&1 | ForEach-Object { "$_" }; $rc = $LASTEXITCODE
  foreach ($l in $out) { Log "  $l" }; Log "  (exit $rc)"
  $mid = [Environment]::GetEnvironmentVariable('Path', 'User')
  Verdict 'install-adds-user-path' ($rc -eq 0 -and ($mid -split ';') -contains "$env:NANOSB_HOME\bin") "exit=$rc"
  # A new process sees nanosb from the user PATH.
  $fresh = & powershell.exe -NoProfile -Command "`$env:Path = [Environment]::GetEnvironmentVariable('Path','Machine') + ';' + [Environment]::GetEnvironmentVariable('Path','User'); (Get-Command nanosb.exe).Source; nanosb.exe --version" 2>&1 | ForEach-Object { "$_" }
  Log "new terminal: $($fresh -join ' | ')"
  Verdict 'install-new-terminal' (($fresh -join ' ') -match [regex]::Escape("$env:NANOSB_HOME\bin\nanosb.exe") -and ($fresh -join ' ') -match 'nanosb \d') 'a new terminal resolves nanosb from the user PATH'
  Log 'PS> powershell -ExecutionPolicy Bypass -File uninstall.ps1 -RemoveData'
  $out = & powershell.exe -NoProfile -ExecutionPolicy Bypass -File "$Root\dl\uninstall.ps1" -RemoveData 2>&1 | ForEach-Object { "$_" }; $rc = $LASTEXITCODE
  foreach ($l in $out) { Log "  $l" }; Log "  (exit $rc)"
  $after = [Environment]::GetEnvironmentVariable('Path', 'User')
  Verdict 'uninstall-removedata' ($rc -eq 0 -and -not (Test-Path $env:NANOSB_HOME)) "exit=$rc home removed"
  Verdict 'uninstall-path-restored' ($after -ceq $before) 'user PATH restored byte for byte'
}
if ($Part -eq 'config-cwd') {
  Section '--config <file> run from the directory that holds it'
  $cd = "$W\cfg-cwd"; New-Item -ItemType Directory -Force $cd | Out-Null
  Set-Content "$cd\sandbox.yml" "sandboxes:`n  v-cfg:`n    image: $Img`n    memory: 1024`n" -Encoding utf8
  Push-Location $cd
  Step 'config-file-in-cwd' @('--config', 'sandbox.yml') 0 -Sec 30 | Out-Null
  Step 'config-abs-file-in-cwd' @('--config', "$cd\sandbox.yml") 0 -Sec 30 | Out-Null
  Pop-Location
  Nsb @('rm', '-f', 'v-cfg') | Out-Null
}
Log "verify.ps1 part=$Part finished $((Get-Date).ToUniversalTime().ToString('o'))"
$f = @(Get-Content $S | Where-Object { $_ -like 'FAIL*' }).Count; $p = @(Get-Content $S | Where-Object { $_ -like 'PASS*' }).Count
"PART=$Part PASS=$p FAIL=$f"
Get-Content $S | Where-Object { $_ -like 'FAIL*' }
