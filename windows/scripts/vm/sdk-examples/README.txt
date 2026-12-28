nanosandbox SDK examples on Windows (C:\dev\sdk-examples)
==========================================================

Every nanosandbox SDK (Python, TypeScript/Node, Go, Ruby, Java, Kotlin, C#/.NET,
Rust) runs its examples here against the Windows runtime (nanosb-runtime.exe,
one WHP microVM per sandbox). Everything runs as the normal user; no admin.

What each SDK runs (sources: src\sdk\<lang>\examples):
  quickstart-connect  connect to a running helper (named pipe), create an alpine
                      sandbox, exec, write/read a file, read logs, stop, remove
  quickstart-managed  the same, but the SDK's ManagedRuntime starts and stops
                      the helper itself
  docker-connect      a Docker-enabled sandbox (claude-docker image) runs
                      `docker run hello-world`

Layout
  run-all.ps1           all SDKs, prints a PASS/FAIL table, exit 0 = all passed
  run-<sdk>.ps1         one SDK (python, typescript, go, ruby, java, kotlin, dotnet, rust)
  run-provision.ps1     each SDK's ManagedRuntime installs the runtime itself into an
                        empty NANOSB_HOME (offline mode refused first, then download
                        of nanosandbox-runtime-windows-amd64.zip over local HTTP)
  run-live-tests.ps1    each SDK's live microVM test suite (NANOSB_E2E=1)
  setup-kit.ps1         rebuild: clone sources, build the runtime zip, install it
  env.ps1, lib.ps1      toolchain PATH and shared functions
  home\                 NANOSB_HOME: the installed runtime (home\bin\nanosb-runtime.exe,
                        krun.dll, libkrunfw.dll, gvproxy.exe, exec-agent), images, state
  src\                  the nanosandbox sources (SDKs and examples)
  dist\                 nanosandbox-runtime-windows-amd64.zip (+ .sha256)
  logs\                 one log per example run; evidence\ holds the first verified run
  C:\dev\sdk-tools      Python, Node, Go, JDK 21 + Maven, .NET 8, Ruby

Run (on the VM, as the user):
  powershell -NoProfile -ExecutionPolicy Bypass -File C:\dev\sdk-examples\run-all.ps1
  powershell -NoProfile -ExecutionPolicy Bypass -File C:\dev\sdk-examples\run-all.ps1 -Sdk python,go
  powershell -NoProfile -ExecutionPolicy Bypass -File C:\dev\sdk-examples\run-python.ps1 -Only quickstart-connect

Run remotely from the Mac (the VM must be running: windows/scripts/vm/vm-up.sh):
  cd windows/scripts/vm
  ./vm-exec.sh --as user --timeout 85 --tail 60 -- powershell -NoProfile -ExecutionPolicy Bypass -File C:\dev\sdk-examples\run-all.ps1
  ./vm-exec.sh --as user --timeout 30 --tail 40 -- powershell -NoProfile -ExecutionPolicy Bypass -File C:\dev\sdk-examples\run-rust.ps1

One example by hand (PowerShell, as the user):
  . C:\dev\sdk-examples\env.ps1; cd $Src
  python sdk\python\examples\quickstart.py          # ManagedRuntime starts the helper
  node sdk\typescript\examples\docker.mjs C:\path\helper.sock   # against a running helper
