@rem Evidence for WIN-71: no symlink privilege, Developer Mode off, WSL state.
whoami /priv | findstr /i "SeCreateSymbolicLinkPrivilege" || echo NO_SeCreateSymbolicLinkPrivilege
reg query "HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\AppModelUnlock" /v AllowDevelopmentWithoutDevLicense 2>nul || echo DEVMODE_KEY_ABSENT
icacls C:\dev\spike\run\share | findstr /i "%USERNAME%"
