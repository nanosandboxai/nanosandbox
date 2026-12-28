@rem W1 spike device matrix, part 3 (optional): virtio-fs from NTFS, pause by thread suspend, TSI by IP. Run --as user.
set B=C:\dev\spike\bin\boot.exe
set R=C:\dev\spike\run
echo === FS prepare share
powershell -NoProfile -ExecutionPolicy Bypass -File C:\dev\spike\mkrepo.ps1
set "PATH=C:\Program Files\Git\cmd;%PATH%"
cd /d %R%\share\repo && git status --porcelain > nul && cd /d %R%
powershell -NoProfile -Command "$t=Measure-Command { git -C C:\dev\spike\run\share\repo status --porcelain | Out-Null }; 'HOST_GIT_STATUS: {0:N2} s' -f $t.TotalSeconds"
echo === FS virtio-fs share (with gvproxy for apk add git)
%B% run --log error --dir %R%\fs --timeout 240 --gvproxy C:\dev\spike\dl\gvproxy-windows.exe --share work=%R%\share --script-file C:\dev\spike\guest\fs.sh
echo exit=!ERRORLEVEL!
taskkill /f /im gvproxy-windows.exe >nul 2>&1
echo --- host view of the share
dir /a %R%\share | findstr /i "txt run.sh"
fsutil file queryCaseSensitiveInfo %R%\share
echo === PAUSE (NtSuspendProcess 10 s)
%B% pause -- --log off --dir %R%\pause --timeout 120 --script-file C:\dev\spike\guest\tick.sh
echo === TSI by IP
%B% run --log error --dir %R%\tsi --timeout 90 --tsi --script-file C:\dev\spike\guest\tsi2.sh
echo exit=!ERRORLEVEL!
