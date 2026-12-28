@rem Build the production libkrunfw.dll (-windows config) in a libkrun guest on this VM.
@rem Results: C:\dev\spike\krunfw-win\{libkrunfw.dll,kernel.config,SHA256SUMS,make.log}.
set R=C:\dev\spike\run\kbuild
set O=C:\dev\spike\krunfw-win
if not exist %R% mkdir %R%
if not exist %O%\patches mkdir %O%\patches
if exist %R%\scratch.img del %R%\scratch.img
fsutil file createnew %R%\scratch.img 12884901888 >nul || exit /b 1
copy /y C:\dev\spike\img\rootfs.ext4 %R%\root.ext4 >nul || exit /b 1
C:\dev\spike\bin\boot.exe run --log error --vcpus 4 --ram 6144 --root %R%\root.ext4 --data %R%\scratch.img --dir %R% --timeout 5000 --gvproxy C:\dev\spike\dl\gvproxy-windows.exe --share out=%O% --script-file C:\dev\spike\build-in-guest.sh > %R%\guest.log 2>&1
echo exit=!ERRORLEVEL!
taskkill /f /im gvproxy-windows.exe >nul 2>&1
powershell -NoProfile -Command "Get-Content C:\dev\spike\run\kbuild\guest.log -Tail 25"
del %R%\scratch.img
