@rem Reset C:\dev\spike\libkrun to the pinned upstream commit and apply our patches
@rem (deps\libkrun-patches\*.patch, copied to C:\dev\spike\patches\libkrun) in name order.
setlocal
set LK=C:\dev\spike\libkrun
set PIN=f6f5811a91bb44015a4c46b02e529f06e55dc166
git -C %LK% -c advice.detachedHead=false checkout -q -f %PIN% || exit /b 1
git -C %LK% clean -q -fd -e target || exit /b 1
for /f "delims=" %%p in ('dir /b /on C:\dev\spike\patches\libkrun\*.patch 2^>nul') do (
  echo applying %%p
  git -C %LK% apply --whitespace=nowarn C:\dev\spike\patches\libkrun\%%p || exit /b 1
)
git -C %LK% status --short
endlocal
