# Create the virtio-fs share with a 10,000-file git repository (run as the test user).
$ErrorActionPreference = 'Continue'
$s = 'C:\dev\spike\run\share'
if (Test-Path $s) { Remove-Item -Recurse -Force $s }
New-Item -ItemType Directory -Force "$s\repo" | Out-Null
foreach ($d in 0..99) {
  $dir = "$s\repo\d$d"; New-Item -ItemType Directory $dir | Out-Null
  foreach ($f in 0..99) { [IO.File]::WriteAllText("$dir\f$f.txt", "file $d/$f`n") }
}
$env:Path = 'C:\Program Files\Git\cmd;' + $env:Path
Set-Location "$s\repo"
cmd /c "git init -q && git add -A && git -c user.name=spike -c user.email=spike@localhost commit -q -m init && git status --porcelain | find /c /v """" 2>&1"
"repo files: " + (Get-ChildItem -Recurse -File "$s\repo" -Exclude .git | Where-Object { $_.FullName -notmatch '\\.git\\' }).Count
