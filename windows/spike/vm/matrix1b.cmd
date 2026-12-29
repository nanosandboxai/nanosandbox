@rem Part 1b: re-run of block check (ro,noload root) and the boot benchmark. Run --as user.
set B=C:\dev\spike\bin\boot.exe
set R=C:\dev\spike\run
echo === BLOCK write (ro root + rw data disk)
%B% run --log error --root-ro --data C:\dev\spike\img\data.ext4 --dir %R%\blk --timeout 60 --script-file C:\dev\spike\guest\data-write.sh
echo === BLOCK read (second boot)
%B% run --log error --root-ro --data C:\dev\spike\img\data.ext4 --dir %R%\blk --timeout 60 --script-file C:\dev\spike\guest\data-read.sh
echo === BENCH (5 boots, 2 vCPU, 1024 MiB)
%B% bench 5 -- --log off --dir %R%\bench -- "uname -a; nproc; echo SPIKE_OK"
