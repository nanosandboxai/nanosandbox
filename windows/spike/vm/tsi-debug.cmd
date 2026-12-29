@rem TSI with libkrun debug logging; filtered.
C:\dev\spike\bin\boot.exe run --log debug --dir C:\dev\spike\run\tsi --timeout 90 --tsi --script-file C:\dev\spike\guest\tsi.sh > C:\dev\spike\run\tsi\debug.log 2>&1
findstr /i "tsi connect error warn WGET wsa refused" C:\dev\spike\run\tsi\debug.log | findstr /v /i "PACKET virtio_fs" > C:\dev\spike\run\tsi\filtered.log
powershell -NoProfile -Command "Get-Content C:\dev\spike\run\tsi\filtered.log | Select-Object -First 45 | ForEach-Object { if ($_.Length -gt 260) { $_.Substring(0,260) } else { $_ } }"
