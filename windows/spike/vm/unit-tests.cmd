@rem libkrun unit tests for our patches, as the calling user (run --as user: no symlink privilege).
call C:\dev\spike\env.cmd
set CARGO_TARGET_DIR=C:\dev\spike\run\ttarget
cd /d C:\dev\spike\libkrun || exit /b 1
whoami /priv | findstr /i "symbolic"
cargo +stable test --release -p krun-utils --lib -- windows::epoll 2>&1 | findstr /r /c:"^test " /c:"test result" /c:"error" /c:"panicked"
cargo +stable test --release -p krun-devices --lib -- tsi_dgram lx_symlink --nocapture 2>&1 | findstr /r /c:"^test " /c:"test result" /c:"DIAG" /c:"error\[" /c:"panicked"
