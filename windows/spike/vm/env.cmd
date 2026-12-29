@rem W1 spike build/run environment (on top of vm-exec.sh's MSVC + Rust env).
set PATH=C:\llvm\bin;C:\dev\spike\bin;%PATH%
set LIBCLANG_PATH=C:\llvm\bin
set CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER=clang
set CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_RUSTFLAGS=-C link-arg=-target -C link-arg=x86_64-linux-gnu -C link-arg=-fuse-ld=lld
set CARGO_TARGET_DIR=C:\dev\spike\target
