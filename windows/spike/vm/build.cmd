@rem W1 spike: build libkrunfw.dll (shim) and boot.exe on the VM, install to C:\dev\spike\bin.
call C:\dev\spike\env.cmd
call C:\dev\spike\apply-patches.cmd || exit /b 1
set KRUNFW_SO=C:\dev\spike\krunfw-linux\lib\x86_64-linux-gnu\libkrunfw.so.6.0.0
if not exist C:\dev\spike\bin mkdir C:\dev\spike\bin
cd /d C:\dev\spike\krunfw-shim || exit /b 1
cargo +stable build --release || exit /b 1
if not exist C:\dev\spike\boot\Cargo.lock copy C:\dev\spike\libkrun\Cargo.lock C:\dev\spike\boot\Cargo.lock >nul
cd /d C:\dev\spike\boot || exit /b 1
cargo +stable build --release || exit /b 1
copy /y C:\dev\spike\target\release\libkrunfw.dll C:\dev\spike\bin\ >nul || exit /b 1
copy /y C:\dev\spike\target\release\boot.exe C:\dev\spike\bin\ >nul || exit /b 1
dir C:\dev\spike\bin
rustc +stable -V
