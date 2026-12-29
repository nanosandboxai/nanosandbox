@rem WIN-70: TSI DNS (UDP) then TCP, 20 rounds + mixed parallel stress. Run --as user.
set B=C:\dev\spike\bin\boot.exe
set R=C:\dev\spike\run
if not exist %R%\tsi mkdir %R%\tsi
echo === TSI stress
%B% run --log warn --dir %R%\tsi --timeout 400 --tsi --script-file C:\dev\spike\guest\tsi-stress.sh > %R%\tsi\stress.log 2>&1
echo exit=!ERRORLEVEL!
findstr /c:"SEQ_" /c:"WORKER" /c:"WARN" /c:"ERROR" /c:"SPIKE_OK" /c:"TIMEOUT" %R%\tsi\stress.log
