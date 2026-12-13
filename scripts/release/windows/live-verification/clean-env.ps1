# Dot-source: reduce the environment to a fresh user logon's basics (no dev
# toolchain, no NANOSB_* overrides) and put only the release install on PATH.
# $Root: the verification directory (NSB_VERIFY_ROOT, default C:\nsb-verify-20261213)
# with dl\ holding the release assets; the install goes to $Root\home.
$Root = if ($env:NSB_VERIFY_ROOT) { $env:NSB_VERIFY_ROOT } else { 'C:\nsb-verify-20261213' }
$keep = 'SystemRoot','windir','SystemDrive','ComSpec','PATHEXT','TEMP','TMP','USERPROFILE','USERNAME','USERDOMAIN',
  'HOMEDRIVE','HOMEPATH','APPDATA','LOCALAPPDATA','ProgramData','ProgramFiles','ProgramFiles(x86)','ProgramW6432',
  'CommonProgramFiles','CommonProgramFiles(x86)','CommonProgramW6432','PUBLIC','ALLUSERSPROFILE','NUMBER_OF_PROCESSORS',
  'PROCESSOR_ARCHITECTURE','PROCESSOR_IDENTIFIER','PROCESSOR_LEVEL','PROCESSOR_REVISION','OS','COMPUTERNAME','PSModulePath',
  'DriverData','Path'
Get-ChildItem env: | Where-Object { $keep -notcontains $_.Name } | ForEach-Object { Remove-Item -LiteralPath "env:$($_.Name)" }
$env:NANOSB_HOME = "$Root\home"
$env:Path = "$Root\home\bin;C:\Windows\system32;C:\Windows;C:\Windows\System32\Wbem;C:\Windows\System32\WindowsPowerShell\v1.0;C:\Windows\System32\OpenSSH;C:\Program Files\Git\cmd"
$env:NO_COLOR = '1'
