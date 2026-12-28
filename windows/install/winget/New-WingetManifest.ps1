<#
.SYNOPSIS
  Generate the winget manifests (multi-file, schema 1.10.0) for a nanosandbox
  release zip.

.DESCRIPTION
  The package is the release zip installed as a winget "zip" installer with
  a nested "exe" installer: bin\nanosb-win-setup.exe install. It verifies
  the release, copies it into %USERPROFILE%\.nanosandbox\bin, adds that one
  directory to the user PATH and registers itself in Apps & features (per
  user, no admin). winget uninstall runs its uninstall command, which
  removes the files and restores the user PATH. (winget's own "portable"
  installer cannot: without Developer Mode it adds the package directory to
  the user PATH and leaves it there on uninstall.)

  The version comes from the zip's BUILDINFO.txt, the value the installer
  writes to Apps & features, so the manifest always matches what winget
  finds after the install. The installer SHA-256 is computed from the zip,
  so the manifest always matches the file at -Url.

.EXAMPLE
  ./New-WingetManifest.ps1 -Zip nanosb-windows-amd64.zip `
    -Url https://github.com/nanosandboxai/nanosandbox/releases/download/v0.9.0/nanosb-windows-amd64.zip `
    -OutDir manifests
#>
param(
  [Parameter(Mandatory)] [string]$Zip,
  # Must match the zip's BUILDINFO.txt; default: taken from it.
  [string]$Version,
  [Parameter(Mandatory)] [string]$Url,
  [Parameter(Mandatory)] [string]$OutDir,
  [string]$PackageIdentifier = 'NanosandboxAI.Nanosandbox'
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
$Zip = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Zip)
$OutDir = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($OutDir)

Add-Type -AssemblyName System.IO.Compression.FileSystem
$archive = [IO.Compression.ZipFile]::OpenRead($Zip)
try {
  $names = @($archive.Entries | ForEach-Object { $_.FullName -replace '/', '\' })
  $exes = @($names | Where-Object { $_ -match '^bin\\[^\\]+\.exe$' } | Sort-Object)
  $info = $archive.Entries | Where-Object { $_.FullName -eq 'BUILDINFO.txt' }
  if (-not $info) { throw "no BUILDINFO.txt in $Zip" }
  $r = New-Object IO.StreamReader($info.Open())
  try { $first = $r.ReadLine() } finally { $r.Dispose() }
} finally { $archive.Dispose() }
if ($names -notcontains 'bin\nanosb-win-setup.exe') { throw "no bin\nanosb-win-setup.exe (the installer) in $Zip" }
if ($first -notmatch '^nanosandbox (\S+) ') { throw "BUILDINFO.txt in $Zip starts with '$first', not 'nanosandbox <version> ...'" }
$zipVersion = $Matches[1]
if (-not $Version) { $Version = $zipVersion }
if ($Version -ne $zipVersion) { throw "-Version $Version does not match the zip's BUILDINFO.txt ($zipVersion)" }
$sha = (Get-FileHash -Algorithm SHA256 $Zip).Hash.ToUpper()

$schema = '1.10.0'
New-Item -ItemType Directory -Force -Path $OutDir | Out-Null
function Write-Manifest($name, $kind, [string[]]$body) {
  $lines = @(
    "# yaml-language-server: `$schema=https://aka.ms/winget-manifest.$kind.$schema.schema.json"
    "PackageIdentifier: $PackageIdentifier"
    "PackageVersion: $Version"
  ) + $body + @("ManifestType: $kind", "ManifestVersion: $schema")
  [IO.File]::WriteAllLines((Join-Path $OutDir $name), $lines, (New-Object Text.UTF8Encoding $false))
}

Write-Manifest "$PackageIdentifier.yaml" 'version' @('DefaultLocale: en-US')

# The executables a new terminal finds on the PATH after the install.
$commands = foreach ($e in $exes) { '  - ' + [IO.Path]::GetFileNameWithoutExtension($e) }
Write-Manifest "$PackageIdentifier.installer.yaml" 'installer' (@(
  'InstallerType: zip'
  'NestedInstallerType: exe'
  'NestedInstallerFiles:'
  '  - RelativeFilePath: bin\nanosb-win-setup.exe'
  'Scope: user'
  'InstallModes:'
  '  - silent'
  '  - silentWithProgress'
  'InstallerSwitches:'
  '  Silent: install'
  '  SilentWithProgress: install'
  '  Interactive: install'
  'UpgradeBehavior: install'
  'Commands:'
) + $commands + @(
  'ProductCode: nanosandbox'
  'AppsAndFeaturesEntries:'
  '  - DisplayName: nanosandbox'
  '    Publisher: nanosandbox'
  "    DisplayVersion: $Version"
  '    ProductCode: nanosandbox'
  '    InstallerType: exe'
  'MinimumOSVersion: 10.0.22000.0'
  'Installers:'
  '  - Architecture: x64'
  "    InstallerUrl: $Url"
  "    InstallerSha256: $sha"
))

Write-Manifest "$PackageIdentifier.locale.en-US.yaml" 'defaultLocale' @(
  'PackageLocale: en-US'
  'Publisher: nanosandbox'
  'PublisherUrl: https://github.com/nanosandboxai'
  'PackageName: nanosandbox'
  'PackageUrl: https://github.com/nanosandboxai/nanosandbox'
  'License: Apache-2.0'
  'LicenseUrl: https://github.com/nanosandboxai/nanosandbox/blob/main/LICENSE'
  'ShortDescription: Run AI coding agents in isolated microVM sandboxes.'
  'Description: nanosandbox runs each sandbox as a lightweight virtual machine (Windows Hypervisor Platform on Windows). Requires the Windows Hypervisor Platform feature; run nanosb-win-setup check to verify the machine.'
  'Tags:'
  '  - sandbox'
  '  - microvm'
  '  - ai-agents'
)
Write-Host "wrote 3 manifests for $Version to $OutDir ($($exes.Count) command(s), sha256 $sha)"
