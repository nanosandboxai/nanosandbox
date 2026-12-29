@rem WIN-72: 10 x (10 s NtSuspendProcess pause, resume), guest vs host wall clock,
@rem with the production -windows kernel (libkrunfw.dll from build-krunfw.cmd). Run --as user.
set BP=C:\dev\spike\bin-prod
if not exist %BP% mkdir %BP%
copy /y C:\dev\spike\bin\boot.exe %BP%\ >nul || exit /b 1
copy /y C:\dev\spike\krunfw-win\libkrunfw.dll %BP%\ >nul || exit /b 1
set R=C:\dev\spike\run
if not exist %R%\pause mkdir %R%\pause
%BP%\boot.exe pause --cycles 10 --secs 10 -- --log error --vsock --dir %R%\pause --timeout 400 --script-file C:\dev\spike\guest\probe.sh
echo exit=!ERRORLEVEL!
