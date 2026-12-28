<#
.SYNOPSIS
  Fail if a Windows binary we ship needs the Visual C++ runtime.

.DESCRIPTION
  A clean Windows 11 has the Universal CRT (ucrtbase.dll, the
  api-ms-win-crt-* sets) but not the Visual C++ Redistributable
  (vcruntime140.dll, msvcp140.dll, ...). A binary that imports one of those
  does not start there: STATUS_DLL_NOT_FOUND (0xC0000135). Build machines and
  GitHub's windows runners have the redistributable installed, so an install
  test on them cannot see this; this check reads the PE import tables instead.

  Our MSVC builds link the C runtime statically (-C target-feature=+crt-static)
  so they import none of these DLLs.

  Reads the import and delay-import directories of every -Path that is a PE
  file (others are skipped), prints `<file>: <dll> ...`, and throws if any
  imports a DLL matching -Deny. Works on Windows PowerShell 5.1 and pwsh 7.

.EXAMPLE
  ./deps/check-pe-imports.ps1 -Path out\bin\krun.dll, out\bin\gvproxy.exe
#>
[CmdletBinding()]
param(
  [Parameter(Mandatory)] [string[]]$Path,
  # The Visual C++ Redistributable's DLLs (and the debug CRT, which is not
  # redistributable at all).
  [string]$Deny = '^(vcruntime\d+(_\d+)?|msvcp\d+(_\w+)?|concrt\d+|vccorlib\d+|vcomp\d+|msvcr\d+|ucrtbased)\.dll$'
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

function Get-PeImports([byte[]]$b) {
  if ($b.Length -lt 0x40 -or $b[0] -ne 0x4D -or $b[1] -ne 0x5A) { return $null }   # 'MZ'
  $pe = [BitConverter]::ToInt32($b, 0x3C)
  if ($pe -lt 0 -or $pe + 24 -gt $b.Length -or [BitConverter]::ToUInt32($b, $pe) -ne 0x4550) { return $null }   # 'PE\0\0'
  $nSec = [BitConverter]::ToUInt16($b, $pe + 6)
  $optSize = [BitConverter]::ToUInt16($b, $pe + 20)
  $opt = $pe + 24
  $magic = [BitConverter]::ToUInt16($b, $opt)
  $dirs = switch ($magic) { 0x10b { $opt + 96 } 0x20b { $opt + 112 } default { throw "unknown optional header magic 0x{0:X}" -f $magic } }
  $secs = $opt + $optSize
  $toOff = {
    param([uint32]$rva)
    for ($i = 0; $i -lt $nSec; $i++) {
      $s = $secs + 40 * $i
      $va = [BitConverter]::ToUInt32($b, $s + 12)
      $size = [Math]::Max([BitConverter]::ToUInt32($b, $s + 8), [BitConverter]::ToUInt32($b, $s + 16))
      if ($rva -ge $va -and $rva -lt $va + $size) { return [int]($rva - $va + [BitConverter]::ToUInt32($b, $s + 20)) }
    }
    throw ("RVA 0x{0:X} is in no section" -f $rva)
  }
  $str = {
    param([uint32]$rva)
    $o = & $toOff $rva; $e = $o
    while ($b[$e] -ne 0) { $e++ }
    [Text.Encoding]::ASCII.GetString($b, $o, $e - $o)
  }
  $names = New-Object System.Collections.Generic.List[string]
  # Directory 1: imports, 20-byte descriptors, name RVA at +12.
  $rva = [BitConverter]::ToUInt32($b, $dirs + 8)
  if ($rva) {
    $o = & $toOff $rva
    while ($true) {
      $name = [BitConverter]::ToUInt32($b, $o + 12)
      if (-not $name -and -not [BitConverter]::ToUInt32($b, $o)) { break }
      $names.Add((& $str $name)); $o += 20
    }
  }
  # Directory 13: delay imports, 32-byte descriptors, name RVA at +4.
  $rva = [BitConverter]::ToUInt32($b, $dirs + 13 * 8)
  if ($rva) {
    $o = & $toOff $rva
    while ($true) {
      $name = [BitConverter]::ToUInt32($b, $o + 4)
      if (-not $name) { break }
      $names.Add((& $str $name)); $o += 32
    }
  }
  , $names.ToArray()
}

$bad = @()
foreach ($p in $Path) {
  $full = (Resolve-Path -LiteralPath $p).Path
  $dlls = Get-PeImports ([IO.File]::ReadAllBytes($full))
  if ($null -eq $dlls) { Write-Host "$p`: not a PE file, skipped"; continue }
  $dlls = @($dlls | Sort-Object -Unique)
  Write-Host "$p`: $($dlls -join ' ')"
  foreach ($d in $dlls) { if ($d -match $Deny) { $bad += "$p imports $d" } }
}
if ($bad) {
  throw ("needs the Visual C++ Redistributable, which a clean Windows does not have (build with -C target-feature=+crt-static):`n  " + ($bad -join "`n  "))
}
Write-Host 'PE imports OK: no Visual C++ runtime DLLs'
