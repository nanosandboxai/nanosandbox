@rem Part 3b: TSI TCP by IP with debug log; host git status timing for comparison. Run --as user.
C:\dev\spike\bin\boot.exe run --log debug --dir C:\dev\spike\run\tsi --timeout 60 --tsi --script-file C:\dev\spike\guest\tsi3.sh > C:\dev\spike\run\tsi\debug3.log 2>&1
findstr /c:"<-" /c:"WARN" /c:"result:" C:\dev\spike\run\tsi\debug3.log | findstr /v /c:"init_or_kernel"
