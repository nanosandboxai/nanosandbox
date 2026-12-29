@rem WIN-71 diag: which permission does a Medium-integrity user lack to set NTFS per-directory case sensitivity?
whoami
set P=C:\dev\spike\run\csprobe
if exist %P% rmdir /s /q %P%
mkdir %P%
echo --- ACL of new dir under C:\dev
icacls %P%
fsutil file setCaseSensitiveInfo %P% enable
echo --- grant self (D,DC = delete, delete child) as owner, retry
icacls %P% /grant "%USERNAME%:(OI)(CI)(F)" >nul
icacls %P% | findstr /i "%USERNAME%"
fsutil file setCaseSensitiveInfo %P% enable
fsutil file queryCaseSensitiveInfo %P%
echo --- under the user profile
set Q=%LOCALAPPDATA%\csprobe
if exist %Q% rmdir /s /q %Q%
mkdir %Q%
fsutil file setCaseSensitiveInfo %Q% enable
fsutil file queryCaseSensitiveInfo %Q%
rmdir /s /q %Q%
