# Pester 5 unit tests for the pure parts of scripts/desktop/install-desktop.ps1
# and uninstall-desktop.ps1. The scripts run their main function when executed,
# so the tests load only their function definitions (from the parsed AST).
#
#   pwsh -NoProfile -Command "Invoke-Pester -Path test/desktop-installer.Tests.ps1 -Output Detailed"
#
# Run by ci.yml `desktop-windows`; any pwsh with Pester 5 runs them (no Windows needed).

BeforeAll {
  function Import-ScriptFunctions([string]$path) {
    $tokens = $null; $errors = $null
    $ast = [System.Management.Automation.Language.Parser]::ParseFile($path, [ref]$tokens, [ref]$errors)
    if ($errors) { throw "parse errors in ${path}: $($errors -join '; ')" }
    $ast.FindAll({ param($n) $n -is [System.Management.Automation.Language.FunctionDefinitionAst] }, $false) |
      ForEach-Object { . ([scriptblock]::Create($_.Extent.Text)) }
  }
  $root = Split-Path -Parent $PSScriptRoot
  $script:Install = Join-Path $root 'scripts/desktop/install-desktop.ps1'
  $script:Uninstall = Join-Path $root 'scripts/desktop/uninstall-desktop.ps1'
  # Dot-sourced into this scope; the uninstaller's copies of the shared
  # helpers load last and are tested under 'shared helpers' below.
  . Import-ScriptFunctions $script:Install
  . Import-ScriptFunctions $script:Uninstall
}

Describe 'both scripts parse' {
  It '<_> has no parse errors' -ForEach @('install-desktop.ps1', 'uninstall-desktop.ps1') {
    $p = Join-Path (Split-Path -Parent $PSScriptRoot) "scripts/desktop/$_"
    $tokens = $null; $errors = $null
    [System.Management.Automation.Language.Parser]::ParseFile($p, [ref]$tokens, [ref]$errors) | Out-Null
    $errors | Should -BeNullOrEmpty
  }

  It 'the shared helpers are identical in both scripts' {
    $defs = foreach ($p in $script:Install, $script:Uninstall) {
      $t = $null; $e = $null
      $ast = [System.Management.Automation.Language.Parser]::ParseFile($p, [ref]$t, [ref]$e)
      $h = @{}
      $ast.FindAll({ param($n) $n -is [System.Management.Automation.Language.FunctionDefinitionAst] }, $false) |
        ForEach-Object { $h[$_.Name] = $_.Extent.Text }
      , $h
    }
    foreach ($n in 'Get-UninstallKeyPath', 'Get-UninstallerFromEntry', 'Get-InstallDirFromEntry', 'Get-AppExeFromEntry') {
      $defs[1][$n] | Should -Be $defs[0][$n] -Because "$n is copied between the scripts"
    }
  }
}

Describe 'Get-Sha256' {
  It 'hashes a file without Get-FileHash, which may be missing' {
    Mock Get-FileHash { throw 'no such command' }
    $file = Join-Path $TestDrive 'with [brackets].txt'
    [IO.File]::WriteAllText($file, 'abc')
    Get-Sha256 $file | Should -BeExactly 'ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad'
    Should -Invoke Get-FileHash -Times 0
  }
}

Describe 'ConvertTo-ReleaseTag' {
  It 'maps <in> to <out>' -ForEach @(
    @{ in = ''; out = 'latest' }, @{ in = 'latest'; out = 'latest' }, @{ in = $null; out = 'latest' },
    @{ in = '0.4.0'; out = 'v0.4.0' }, @{ in = 'v0.4.0'; out = 'v0.4.0' }, @{ in = ' 0.4.0-rc.1 '; out = 'v0.4.0-rc.1' }
  ) {
    ConvertTo-ReleaseTag $in | Should -Be $out
  }
}

Describe 'Get-ReleaseAssetUrl' {
  It 'builds the release download URL' {
    Get-ReleaseAssetUrl 'nanosandboxai/nanosandbox' 'v0.4.0' 'checksums-desktop.sha256' |
      Should -Be 'https://github.com/nanosandboxai/nanosandbox/releases/download/v0.4.0/checksums-desktop.sha256'
  }
}

Describe 'Select-ProductTag' {
  It 'skips every tag that is no product release' {
    Select-ProductTag @('windows-deps-v1', 'desktop-stable', 'v0.4.0') | Should -Be 'v0.4.0'
  }
  It 'skips sdk-* tags' { Select-ProductTag @('sdk-v0.3.1', 'v0.4.0', 'v0.3.0') | Should -Be 'v0.4.0' }
  It 'takes the first product tag' { Select-ProductTag @('v0.4.0', 'sdk-v0.3.1') | Should -Be 'v0.4.0' }
  It 'is empty without one' { Select-ProductTag @('sdk-v1', '') | Should -Be '' }
  It 'is empty for nothing' { Select-ProductTag @() | Should -Be '' }
}

Describe 'Get-ExpectedSha256' {
  BeforeAll {
    $script:lines = @(
      'AAAA1111  ./nanosandbox-desktop-darwin-arm64.dmg',
      '',
      'BBBB2222  ./nanosandbox-desktop-windows-amd64-setup.exe',
      'cccc3333 *install-desktop.ps1',
      'dddd4444  uninstall-desktop.ps1',
      'garbage'
    )
  }
  It 'reads a ./name entry, lower-cased' {
    Get-ExpectedSha256 $lines 'nanosandbox-desktop-windows-amd64-setup.exe' | Should -Be 'bbbb2222'
  }
  It 'reads a binary-mode *name entry' { Get-ExpectedSha256 $lines 'install-desktop.ps1' | Should -Be 'cccc3333' }
  It 'reads a bare name entry' { Get-ExpectedSha256 $lines 'uninstall-desktop.ps1' | Should -Be 'dddd4444' }
  It 'is empty for a missing name' { Get-ExpectedSha256 $lines 'other.exe' | Should -Be '' }
  It 'does not match a suffix' { Get-ExpectedSha256 $lines 'setup.exe' | Should -Be '' }
}

Describe 'Get-PlatformProblem' {
  It 'accepts Windows 11 x64' { Get-PlatformProblem $true 'AMD64' 22631 | Should -Be '' }
  It 'accepts lower-case amd64' { Get-PlatformProblem $true 'amd64' 22000 | Should -Be '' }
  It 'refuses Arm64' { Get-PlatformProblem $true 'ARM64' 26100 | Should -BeLike '*Arm64*x64 (AMD64)*' }
  It 'refuses x86' { Get-PlatformProblem $true 'x86' 22631 | Should -BeLike '*Windows on x86*' }
  It 'refuses Windows 10' { Get-PlatformProblem $true 'AMD64' 19045 | Should -BeLike '*Windows 11*build 19045*' }
  It 'refuses other systems' { Get-PlatformProblem $false '' 0 | Should -BeLike '*install-desktop.sh*' }
}

Describe 'shared helpers (uninstall entry)' {
  It 'takes the exe from a quoted DisplayIcon' {
    $e = [pscustomobject]@{ DisplayIcon = '"C:\Users\A B\AppData\Local\Nanosandbox\nanosb-desktop.exe",0' }
    Get-AppExeFromEntry $e | Should -Be 'C:\Users\A B\AppData\Local\Nanosandbox\nanosb-desktop.exe'
  }
  It 'takes the exe from a plain DisplayIcon' {
    $e = [pscustomobject]@{ DisplayIcon = 'C:\X\Nanosandbox\nanosb-desktop.exe' }
    Get-AppExeFromEntry $e | Should -Be 'C:\X\Nanosandbox\nanosb-desktop.exe'
  }
  It 'falls back to InstallLocation' {
    $e = [pscustomobject]@{ InstallLocation = 'C:\X\Nanosandbox\'; UninstallString = '"C:\Y\uninstall.exe"' }
    Get-InstallDirFromEntry $e | Should -Be 'C:\X\Nanosandbox'
  }
  It 'falls back to the uninstaller folder' {
    $e = [pscustomobject]@{ UninstallString = '"C:\Users\A B\AppData\Local\Nanosandbox\uninstall.exe"' }
    Get-InstallDirFromEntry $e | Should -Be 'C:\Users\A B\AppData\Local\Nanosandbox'
  }
  It 'reads a quoted UninstallString with arguments' {
    $e = [pscustomobject]@{ UninstallString = '"C:\N S\uninstall.exe" /P' }
    Get-UninstallerFromEntry $e | Should -Be 'C:\N S\uninstall.exe'
  }
  It 'reads an unquoted UninstallString with arguments' {
    $e = [pscustomobject]@{ UninstallString = 'C:\N\uninstall.exe /S' }
    Get-UninstallerFromEntry $e | Should -Be 'C:\N\uninstall.exe'
  }
  It 'is empty without UninstallString' { Get-UninstallerFromEntry ([pscustomobject]@{}) | Should -Be '' }
  It 'is empty for an empty entry' { Get-AppExeFromEntry ([pscustomobject]@{}) | Should -Be '' }
}

Describe 'Get-HttpStatus' {
  It 'reads the status of a failed request' {
    $e = [pscustomobject]@{ Exception = [pscustomobject]@{ Response = [pscustomobject]@{ StatusCode = 404 } } }
    Get-HttpStatus $e | Should -Be 404
  }
  It 'is 0 without a response' {
    Get-HttpStatus ([pscustomobject]@{ Exception = [pscustomobject]@{ Response = $null } }) | Should -Be 0
  }
}

Describe 'Get-MissingAsset' {
  BeforeAll {
    $script:setupName = 'nanosandbox-desktop-windows-amd64-setup.exe'
    $script:wanted = @($setupName, 'checksums-desktop.sha256')
  }
  It 'is empty when every asset is listed' {
    Get-MissingAsset $true @('install.sh', 'checksums-desktop.sha256', $setupName) $wanted | Should -Be ''
  }
  It 'names a setup.exe that is not listed (v0.3.0)' {
    Get-MissingAsset $true @('install.sh', 'checksums.sha256') $wanted | Should -Be $setupName
  }
  It 'names a checksums file that is not listed' {
    Get-MissingAsset $true @($setupName) $wanted | Should -Be 'checksums-desktop.sha256'
  }
  It 'treats a release without assets as missing them' {
    Get-MissingAsset $true @() $wanted | Should -Be $setupName
  }
  It 'is empty when the API is unavailable' { Get-MissingAsset $false @() $wanted | Should -Be '' }
}

Describe 'Get-ReleaseAssetList' {
  It 'lists the asset names' {
    Mock Invoke-RestMethod { [pscustomobject]@{ assets = @([pscustomobject]@{ name = 'a' }, [pscustomobject]@{ name = 'b' }) } }
    $l = Get-ReleaseAssetList 'o/r' 'v1'
    $l.Known | Should -BeTrue
    $l.Names | Should -Be @('a', 'b')
  }
  It 'is known and empty for a release without assets' {
    Mock Invoke-RestMethod { [pscustomobject]@{ assets = @() } }
    $l = Get-ReleaseAssetList 'o/r' 'v1'
    $l.Known | Should -BeTrue
    $l.Names.Count | Should -Be 0
  }
  It 'is unknown when the API fails' {
    Mock Invoke-RestMethod { throw 'rate limit' }
    (Get-ReleaseAssetList 'o/r' 'v1').Known | Should -BeFalse
  }
  It 'is unknown when a proxy answers with a page' {
    Mock Invoke-RestMethod { '<html></html>' }
    (Get-ReleaseAssetList 'o/r' 'v1').Known | Should -BeFalse
  }
}

Describe 'Save-Url' {
  BeforeAll { Mock Write-Warn { } }
  It 'retries once when the connection drops' {
    $script:calls = 0
    Mock Invoke-WebRequest { $script:calls++; if ($script:calls -eq 1) { throw 'connection closed' } }
    { Save-Url 'https://x/y' 'out' } | Should -Not -Throw
    Should -Invoke Invoke-WebRequest -Times 2 -Exactly
  }
  It 'fails after the second drop' {
    Mock Invoke-WebRequest { throw 'connection closed' }
    { Save-Url 'https://x/y' 'out' } | Should -Throw '*connection closed*'
    Should -Invoke Invoke-WebRequest -Times 2 -Exactly
  }
  It 'does not retry an HTTP error' {
    Mock Get-HttpStatus { 404 }
    Mock Invoke-WebRequest { throw 'not found' }
    { Save-Url 'https://x/y' 'out' } | Should -Throw '*not found*'
    Should -Invoke Invoke-WebRequest -Times 1 -Exactly
  }
}

Describe 'Get-PurgeChoice' {
  It '-RemoveData wins' { Get-PurgeChoice $true '0' | Should -Be 'yes' }
  It 'asks when unset' { Get-PurgeChoice $false '' | Should -Be 'ask' }
  It 'removes on <_>' -ForEach @('1', 'y', 'yes', 'YES') { Get-PurgeChoice $false $_ | Should -Be 'yes' }
  It 'keeps on <_>' -ForEach @('0', 'no', 'n') { Get-PurgeChoice $false $_ | Should -Be 'no' }
}
