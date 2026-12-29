@rem W1 spike device matrix, part 2: vsock exec-agent, virtio-net + gvproxy, TSI. Run --as user.
set B=C:\dev\spike\bin\boot.exe
set R=C:\dev\spike\run
echo === VSOCK exec-agent round trip (guest port 1024 -> host AF_UNIX)
%B% run --log error --dir %R%\vs --timeout 90 --vsock-sock %R%\vs\agent.sock --agent-test -- "/usr/local/bin/exec-agent 1024 & echo AGENT_STARTED; echo SPIKE_OK; sleep 120"
echo exit=!ERRORLEVEL!
echo === NET gvproxy (virtio-net unixstream) + port forward 127.0.0.1:18080 -^> guest:8080
%B% run --log error --dir %R%\net --timeout 120 --gvproxy C:\dev\spike\dl\gvproxy-windows.exe --expose 18080:8080 --script-file C:\dev\spike\guest\net.sh
echo exit=!ERRORLEVEL!
taskkill /f /im gvproxy-windows.exe >nul 2>&1
echo --- gvproxy.log tail
powershell -NoProfile -Command "Get-Content C:\dev\spike\run\net\gvproxy.log -Tail 6"
echo === TSI (no virtio-net)
%B% run --log error --dir %R%\tsi --timeout 90 --tsi --script-file C:\dev\spike\guest\tsi.sh
echo exit=!ERRORLEVEL!
