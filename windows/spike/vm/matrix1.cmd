@rem W1 spike device matrix, part 1: boot timing, vCPUs, block, console. Run --as user.
set B=C:\dev\spike\bin\boot.exe
set R=C:\dev\spike\run
echo === BENCH (5 boots, 2 vCPU, 1024 MiB)
%B% bench 5 -- --log off --dir %R%\bench -- "uname -a; nproc; echo SPIKE_OK"
for %%n in (1 2 4 8) do (
  echo === VCPU %%n
  %B% run --log error --vcpus %%n --dir %R%\vcpu --timeout 60 -- "echo NPROC=$(nproc); echo SPIKE_OK"
  echo exit=!ERRORLEVEL!
)
echo === BLOCK write (ro root + rw data disk)
%B% run --log error --root-ro --data C:\dev\spike\img\data.ext4 --dir %R%\blk --timeout 60 --script-file C:\dev\spike\guest\data-write.sh
echo === BLOCK read (second boot)
%B% run --log error --root-ro --data C:\dev\spike\img\data.ext4 --dir %R%\blk --timeout 60 --script-file C:\dev\spike\guest\data-read.sh
echo === CONSOLE pipes
%B% run --log error --dir %R%\con --timeout 60 --stdin hello-from-host-pipe -- "cat; echo SPIKE_OK"
echo exit=!ERRORLEVEL!
