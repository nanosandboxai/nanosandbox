@rem W1 spike: full device matrix 1-8 on the patched build (libkrun f6f5811 + deps\libkrun-patches
@rem 0001-0003) with the production libkrunfw.dll (-windows config). Run --as user.
setlocal enabledelayedexpansion
set BP=C:\dev\spike\bin-prod
if not exist %BP% mkdir %BP%
copy /y C:\dev\spike\bin\boot.exe %BP%\ >nul || exit /b 1
copy /y C:\dev\spike\krunfw-win\libkrunfw.dll %BP%\ >nul || exit /b 1
set B=%BP%\boot.exe
set R=C:\dev\spike\run
set "PATH=C:\Program Files\Git\cmd;%PATH%"
certutil -hashfile %BP%\libkrunfw.dll SHA256 | findstr /v ":"
whoami /groups | findstr /i "Mandatory"
echo ===== 1 BLOCK write (ro root + rw data disk)
%B% run --log error --root-ro --data C:\dev\spike\img\data.ext4 --dir %R%\blk --timeout 60 --script-file C:\dev\spike\guest\data-write.sh
echo RESULT1a exit=!ERRORLEVEL!
echo ===== 1 BLOCK read (second boot)
%B% run --log error --root-ro --data C:\dev\spike\img\data.ext4 --dir %R%\blk --timeout 60 --script-file C:\dev\spike\guest\data-read.sh
echo RESULT1b exit=!ERRORLEVEL!
echo ===== BENCH 5 boots
%B% bench 5 -- --log off --dir %R%\bench -- "uname -r; nproc; echo SPIKE_OK"
for %%n in (1 2 4 8) do (
  echo ===== 2 VCPU %%n
  %B% run --log error --vcpus %%n --dir %R%\vcpu --timeout 60 -- "echo NPROC=$(nproc); echo SPIKE_OK"
  echo RESULT2 vcpus=%%n exit=!ERRORLEVEL!
)
echo ===== 3 CONSOLE pipes
%B% run --log error --dir %R%\con --timeout 60 --stdin hello-from-host-pipe -- "cat; echo SPIKE_OK"
echo RESULT3 exit=!ERRORLEVEL!
echo ===== 4 VSOCK exec-agent round trip
%B% run --log error --dir %R%\vs --timeout 90 --vsock-sock %R%\vs\agent.sock --agent-test -- "/usr/local/bin/exec-agent 1024 & echo AGENT_STARTED; echo SPIKE_OK; sleep 120"
echo RESULT4 exit=!ERRORLEVEL!
echo ===== 5 NET gvproxy + port forward 127.0.0.1:18080 -^> guest:8080
%B% run --log error --dir %R%\net --timeout 120 --gvproxy C:\dev\spike\dl\gvproxy-windows.exe --expose 18080:8080 --script-file C:\dev\spike\guest\net.sh
echo RESULT5 exit=!ERRORLEVEL!
taskkill /f /im gvproxy-windows.exe >nul 2>&1
echo ===== 6 TSI stress
if not exist %R%\tsi mkdir %R%\tsi
%B% run --log warn --dir %R%\tsi --timeout 400 --tsi --script-file C:\dev\spike\guest\tsi-stress.sh > %R%\tsi\stress.log 2>&1
echo RESULT6 exit=!ERRORLEVEL!
findstr /c:"SEQ_" /c:"WORKER" /c:"WARN" /c:"ERROR" /c:"SPIKE_OK" /c:"TIMEOUT" %R%\tsi\stress.log
echo ===== 7 FS prepare share
powershell -NoProfile -ExecutionPolicy Bypass -File C:\dev\spike\mkrepo.ps1 2>nul | findstr /c:"repo files"
echo ===== 7 FS boot 1
%B% run --log error --dir %R%\fs --timeout 300 --gvproxy C:\dev\spike\dl\gvproxy-windows.exe --share work=%R%\share --script-file C:\dev\spike\guest\fs.sh
echo RESULT7a exit=!ERRORLEVEL!
taskkill /f /im gvproxy-windows.exe >nul 2>&1
echo ===== 7 FS boot 2 (remount)
%B% run --log error --dir %R%\fs --timeout 300 --gvproxy C:\dev\spike\dl\gvproxy-windows.exe --share work=%R%\share --script-file C:\dev\spike\guest\fs2.sh
echo RESULT7b exit=!ERRORLEVEL!
taskkill /f /im gvproxy-windows.exe >nul 2>&1
echo ===== 8 PAUSE 10 x 10 s
if not exist %R%\pause mkdir %R%\pause
%B% pause --cycles 10 --secs 10 -- --log error --vsock --dir %R%\pause --timeout 400 --script-file C:\dev\spike\guest\probe.sh
echo RESULT8 exit=!ERRORLEVEL!
endlocal
