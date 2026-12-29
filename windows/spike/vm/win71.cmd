@rem WIN-71: virtio-fs from NTFS, POSIX semantics, two boots on the same share. Run --as user.
set B=C:\dev\spike\bin\boot.exe
set R=C:\dev\spike\run
set "PATH=C:\Program Files\Git\cmd;%PATH%"
echo === privileges of this token (expect no SeCreateSymbolicLinkPrivilege)
whoami /priv | findstr /i "symbolic"
reg query "HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\AppModelUnlock" /v AllowDevelopmentWithoutDevLicense 2>nul
powershell -NoProfile -Command "'WSL feature: ' + (Get-WindowsOptionalFeature -Online -FeatureName Microsoft-Windows-Subsystem-Linux -ErrorAction SilentlyContinue).State"
echo === FS prepare share (fresh, 10,000-file git repo; case sensitivity NOT set here)
powershell -NoProfile -ExecutionPolicy Bypass -File C:\dev\spike\mkrepo.ps1
fsutil file queryCaseSensitiveInfo %R%\share
powershell -NoProfile -Command "$t=Measure-Command { git -C C:\dev\spike\run\share\repo status --porcelain | Out-Null }; 'HOST_GIT_STATUS: {0:N2} s' -f $t.TotalSeconds"
echo === FS boot 1
%B% run --log error --dir %R%\fs --timeout 300 --gvproxy C:\dev\spike\dl\gvproxy-windows.exe --share work=%R%\share --script-file C:\dev\spike\guest\fs.sh
echo exit=!ERRORLEVEL!
taskkill /f /im gvproxy-windows.exe >nul 2>&1
echo --- host view
fsutil file queryCaseSensitiveInfo %R%\share
fsutil file queryCaseSensitiveInfo %R%\share\repo\d7
dir /a /b %R%\share
fsutil reparsepoint query %R%\share\link.txt | findstr /i "tag length"
echo === FS boot 2 (remount)
%B% run --log error --dir %R%\fs --timeout 300 --gvproxy C:\dev\spike\dl\gvproxy-windows.exe --share work=%R%\share --script-file C:\dev\spike\guest\fs2.sh
echo exit=!ERRORLEVEL!
taskkill /f /im gvproxy-windows.exe >nul 2>&1
