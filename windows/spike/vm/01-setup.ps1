# W1 spike: one-time VM preparation (run as SYSTEM via scripts/vm/vm-ps.sh).
# Downloads only from official upstream sources; versions pinned below.
$ErrorActionPreference = 'Continue'
$ProgressPreference = 'SilentlyContinue'
$env:Path = "C:\Program Files\Git\cmd;C:\rust\cargo\bin;" + $env:Path
$env:RUSTUP_HOME = 'C:\rust\rustup'; $env:CARGO_HOME = 'C:\rust\cargo'
$LIBKRUN_SHA = 'f6f5811a91bb44015a4c46b02e529f06e55dc166'
$LLVM = '23.1.7'
New-Item -ItemType Directory -Force C:\dev\spike\dl, C:\dev\spike\run | Out-Null
icacls C:\dev\spike\run /grant '*S-1-5-32-545:(OI)(CI)M' | Out-Null   # BUILTIN\Users: modify
$log = 'C:\dev\spike\setup.log'
function L($m) { $m | Tee-Object -Append -FilePath $log }
L "== machine"
$os = Get-CimInstance Win32_OperatingSystem
L ("OS=" + $os.Caption + " " + $os.Version + " build " + (Get-ItemProperty 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion').DisplayVersion + "." + (Get-ItemProperty 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion').UBR)
L ("CPU=" + (Get-CimInstance Win32_Processor | Select-Object -First 1).Name + " cores=" + (Get-CimInstance Win32_ComputerSystem).NumberOfLogicalProcessors + " RAM_GB=" + [math]::Round((Get-CimInstance Win32_ComputerSystem).TotalPhysicalMemory/1GB,1))
L ("WHP=" + (Get-WindowsOptionalFeature -Online -FeatureName HypervisorPlatform).State)
L ("rustc=" + (cmd /c "rustc -V 2>&1"))
L "== llvm"
if (-not (Test-Path C:\llvm\bin\clang.exe)) {
  $u = "https://github.com/llvm/llvm-project/releases/download/llvmorg-$LLVM/clang+llvm-$LLVM-x86_64-pc-windows-msvc.tar.xz"
  L "GET $u"
  Invoke-WebRequest -UseBasicParsing $u -OutFile C:\dev\spike\dl\llvm.tar.xz
  New-Item -ItemType Directory -Force C:\llvm | Out-Null
  cmd /c "tar -xf C:\dev\spike\dl\llvm.tar.xz -C C:\llvm --strip-components 1 2>&1" | Select-Object -Last 5 | ForEach-Object { L $_ }
}
L ("clang=" + (cmd /c "C:\llvm\bin\clang.exe --version 2>&1" | Select-Object -First 1))
L ("ld.lld=" + (Test-Path C:\llvm\bin\ld.lld.exe) + " libclang=" + (Test-Path C:\llvm\bin\libclang.dll))
L "== rust musl target"
cmd /c "rustup target add x86_64-unknown-linux-musl 2>&1" | ForEach-Object { L $_ }
L "== libkrun"
if (-not (Test-Path C:\dev\spike\libkrun\.git)) { cmd /c "git clone -q https://github.com/containers/libkrun C:\dev\spike\libkrun 2>&1" | ForEach-Object { L $_ } }
cmd /c "git -C C:\dev\spike\libkrun fetch -q origin 2>&1"
cmd /c "git -C C:\dev\spike\libkrun -c advice.detachedHead=false checkout -q $LIBKRUN_SHA 2>&1" | ForEach-Object { L $_ }
L ("libkrun HEAD=" + (git -C C:\dev\spike\libkrun rev-parse HEAD))
L "== downloads"
$dls = @{
  'libkrunfw-x86_64.tgz' = 'https://github.com/containers/libkrunfw/releases/download/v6.0.0/libkrunfw-x86_64.tgz'
  'gvproxy-windows.exe'  = 'https://github.com/containers/gvisor-tap-vsock/releases/download/v0.9.1/gvproxy-windows.exe'
}
foreach ($k in $dls.Keys) {
  if (-not (Test-Path "C:\dev\spike\dl\$k")) { Invoke-WebRequest -UseBasicParsing $dls[$k] -OutFile "C:\dev\spike\dl\$k" }
  L ("$k sha256=" + (Get-FileHash "C:\dev\spike\dl\$k").Hash + " size=" + (Get-Item "C:\dev\spike\dl\$k").Length)
}
New-Item -ItemType Directory -Force C:\dev\spike\krunfw-linux | Out-Null
cmd /c "tar -xzf C:\dev\spike\dl\libkrunfw-x86_64.tgz -C C:\dev\spike\krunfw-linux 2>&1" | ForEach-Object { L $_ }
Get-ChildItem -Recurse C:\dev\spike\krunfw-linux | ForEach-Object { L ($_.FullName + " " + $_.Length) }
L "== done"
