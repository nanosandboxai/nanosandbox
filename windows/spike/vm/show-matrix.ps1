# Print the latest full-matrix run log from C:\dev\runs, items 1-6 (prompt echo lines dropped).
$f = Get-ChildItem C:\dev\runs\*.log | Sort-Object LastWriteTime -Descending | Where-Object { Select-String -Path $_.FullName -SimpleMatch '===== 8 PAUSE' -Quiet } | Select-Object -First 1
"LOG $($f.FullName)"
$on = $false
foreach ($l in Get-Content $f.FullName) {
  if ($l -match '^C:\\dev\\nanosandbox>' -or $l -eq '' -or $l -match 'LF will be replaced') { continue }
  if ($l -match '===== 7 FS prepare') { break }
  if ($l -match 'Mandatory|=====|RESULT|^[0-9a-f ]{64,}') { $on = $true }
  if ($on -and $l -notmatch '^\[host\] gvproxy') { $l }
}
