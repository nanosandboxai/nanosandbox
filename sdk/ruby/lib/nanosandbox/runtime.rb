# frozen_string_literal: true

# Managed nanosandbox runtime: locate the helper, spawn it, and connect.
#
# Lets a Ruby SDK user manage real sandboxes without starting the helper by
# hand. The helper (`nanosb-runtime serve`) owns the microVM lifecycle; SDK
# calls are protocol messages over its Unix socket (a named pipe on Windows).
#
# If the helper is not installed, `ManagedRuntime` provisions it: it runs the
# shared provisioner (`ensure-runtime.sh` with bash on macOS/Linux,
# `ensure-runtime.ps1` with Windows PowerShell on Windows), which downloads the
# per-platform runtime bundle (nanosb-runtime + libkrunfw + gvproxy +
# exec-agent; on Windows also krun.dll + krun-init) from the release, verifies
# it, and installs it under `$NANOSB_HOME` (default `~/.nanosandbox`, on
# Windows `%USERPROFILE%\.nanosandbox`).
#
# Provisioning is configured by env. `NANOSB_VERSION` selects the runtime
# version to download; when the user has not set it, the SDK pins it to its own
# version (`Nanosandbox::VERSION`), so `gem install nanosandbox-sdk -v 0.3.0`
# provisions runtime v0.3.0. Other knobs: `NANOSB_HOME`, `NANOSB_RUNTIME_URL`,
# `NANOSB_RUNTIME_SHA256`, and `NANOSB_OFFLINE=1` to never download.
#
#   Nanosandbox::ManagedRuntime.open do |rt|
#     client = Nanosandbox::SandboxClient.connect(rt.socket)
#     box = client.create("image" => "library/alpine:latest", "name" => "demo")
#     puts box.exec("echo", ["hi"])["stdout"]
#   end
#
# OS decisions take a `windows:` keyword (default: the running OS) so the
# Windows branch is unit-tested on every OS.

require "tmpdir"
require "tempfile"
require "fileutils"
require_relative "../nanosandbox"

module Nanosandbox
  # Embedded provisioner — shipped with the SDK so auto-provisioning works from
  # an installed gem with no repo present. Kept in sync with
  # scripts/sdk/ensure-runtime.sh.
  EMBEDDED_PROVISIONER = <<~'BASH'
    #!/usr/bin/env bash
    #
    # ensure-runtime.sh — provision the nanosandbox runtime.
    #
    # Ensures the slim runtime (nanosb-runtime helper + libkrunfw + gvproxy +
    # exec-agent) is present under $NANOSB_HOME, downloading + verifying it from the
    # release if necessary. Idempotent: exits 0 silently when the runtime already
    # exists. Invoked by each SDK's ManagedRuntime when the helper is not found.
    #
    # Config (env):
    #   NANOSB_HOME              install root (default ~/.nanosandbox)
    #   NANOSB_VERSION           runtime version to install (required to download)
    #   NANOSB_RUNTIME_URL       release base URL (default the GitHub release)
    #   NANOSB_RUNTIME_SHA256    expected sha256 of the bundle (default: the checksum
    #                            published beside it, <bundle>.sha256)
    #   NANOSB_OFFLINE=1         never download (fail if missing)
    #   NANOSB_VERIFY_COSIGN=1   verify the cosign signature when available
    set -euo pipefail
    
    home="${NANOSB_HOME:-$HOME/.nanosandbox}"
    bin="$home/bin/nanosb-runtime"
    
    # Already installed → done.
    [ -x "$bin" ] && exit 0
    
    ver="${NANOSB_VERSION:-}"
    if [ -z "$ver" ]; then
      echo "ensure-runtime: runtime missing at $bin and NANOSB_VERSION is not set" >&2
      exit 1
    fi
    if [ "${NANOSB_OFFLINE:-0}" = "1" ]; then
      echo "ensure-runtime: runtime missing and NANOSB_OFFLINE=1" >&2
      exit 1
    fi
    
    os="$(uname -s)"
    arch="$(uname -m)"
    case "$os" in Darwin) os=darwin ;; Linux) os=linux ;; *) echo "ensure-runtime: unsupported OS $os" >&2; exit 1 ;; esac
    case "$arch" in arm64 | aarch64) arch=arm64 ;; x86_64 | amd64) arch=x86_64 ;; *) echo "ensure-runtime: unsupported arch $arch" >&2; exit 1 ;; esac
    
    base="${NANOSB_RUNTIME_URL:-https://github.com/nanosandboxai/nanosandbox/releases/download}"
    asset="nanosandbox-runtime-${os}-${arch}.tar.gz"
    url="$base/v${ver}/${asset}"
    
    tmp="$(mktemp -d)"
    trap 'rm -rf "$tmp"' EXIT
    
    # The bundle is installed only if it has the expected sha256: the caller's, else
    # the one published beside it.
    want="${NANOSB_RUNTIME_SHA256:-}"
    if [ -z "$want" ]; then
      curl -fsSL -o "$tmp/$asset.sha256" "$url.sha256" || {
        echo "ensure-runtime: cannot get the runtime's checksum $url.sha256; without it, set NANOSB_RUNTIME_SHA256 to the sha256 of $asset" >&2
        exit 1
      }
      want="$(awk 'NR == 1 { print $1 }' "$tmp/$asset.sha256")"
    fi
    want="$(printf '%s' "$want" | tr -d '[:space:]' | tr 'A-F' 'a-f')"
    case "$want" in *[!0-9a-f]*) want="" ;; esac
    [ "${#want}" -eq 64 ] || {
      echo "ensure-runtime: no sha256 in NANOSB_RUNTIME_SHA256 or $url.sha256; set NANOSB_RUNTIME_SHA256 to the sha256 of $asset" >&2
      exit 1
    }
    
    echo "ensure-runtime: downloading $url" >&2
    curl -fsSL -o "$tmp/$asset" "$url"
    
    if command -v sha256sum >/dev/null 2>&1; then
      got="$(sha256sum "$tmp/$asset" | awk '{print $1}')"
    else
      got="$(shasum -a 256 "$tmp/$asset" | awk '{print $1}')"
    fi
    [ "$got" = "$want" ] || { echo "ensure-runtime: sha256 mismatch for $url (expected $want, got $got)" >&2; exit 1; }
    
    if [ "${NANOSB_VERIFY_COSIGN:-0}" = "1" ] && command -v cosign >/dev/null 2>&1; then
      if curl -fsSL -o "$tmp/$asset.sig" "$url.sig" 2>/dev/null; then
        cosign verify-blob \
          --signature "$tmp/$asset.sig" \
          --certificate-identity-regexp 'https://github.com/nanosandboxai/.*' \
          --certificate-oidc-issuer https://token.actions.githubusercontent.com \
          "$tmp/$asset" >&2
      fi
    fi
    
    # Unpacked beside its place and renamed into it, the helper last: a full disk or a
    # kill in the middle leaves no half of a runtime that the next call takes for
    # installed.
    mkdir -p "$home"
    find "$home" -maxdepth 1 -name '.ensure-runtime.??????' -mmin +60 -exec rm -rf {} + 2>/dev/null || true
    stage="$(mktemp -d "$home/.ensure-runtime.XXXXXX")"
    trap 'rm -rf "$tmp" "$stage"' EXIT
    tar xzf "$tmp/$asset" -C "$stage"
    [ -f "$stage/bin/nanosb-runtime" ] || { echo "ensure-runtime: install failed (no bin/nanosb-runtime in $asset)" >&2; exit 1; }
    chmod +x "$stage/bin/nanosb-runtime"
    [ -f "$stage/bin/gvproxy" ] && chmod +x "$stage/bin/gvproxy" || true
    [ -f "$stage/guest-bin/exec-agent" ] && chmod +x "$stage/guest-bin/exec-agent" || true
    
    if [ "$os" = darwin ] && command -v codesign >/dev/null 2>&1; then
      # Re-sign ad-hoc. macOS requires the com.apple.security.hypervisor entitlement
      # for Hypervisor.framework; pass it when the bundle (or repo) ships a plist so
      # the re-sign does not strip it.
      ent="$stage/entitlements.plist"
      [ -f "$ent" ] || ent="$(cd "$(dirname "$0")/.." && pwd)/../entitlements.plist"
      if [ -f "$ent" ]; then
        codesign --force --sign - --entitlements "$ent" "$stage/bin/nanosb-runtime" 2>/dev/null || true
      else
        codesign --force --sign - "$stage/bin/nanosb-runtime" 2>/dev/null || true
      fi
    fi
    
    # One call at a time puts its files in place; one that comes after another has done
    # so leaves them, as the helper may run by then. The lock is a folder that every
    # system has: a call puts a file with a name of its own into it, and has the lock
    # if no other one is there then. It is held for a moment only: a file whose process
    # is gone, or that is minutes old, is left from a call that was killed, and removed.
    # That can never hit the file of another call, whoever has the lock by then.
    # Two can still install at once when the one with the lock looks gone and is not: its
    # computer slept, it is another user's, it runs on another computer that shares this
    # folder, or a file server's clock is minutes off. Both then put their files in place,
    # each by a rename, and the helper last: the same files if both are of one version,
    # else a mix of two.
    lock="$home/.ensure-runtime.lock"
    mine="$lock/$$.${stage##*.}"
    holder=""
    held_by_another() {
      local file
      for file in "$lock"/*; do
        if [ "$file" = "$mine" ] || [ ! -e "$file" ]; then continue; fi
        holder="${file##*/}"
        holder="${holder%%.*}"
        if kill -0 "$holder" 2>/dev/null && [ -z "$(find "$file" -mmin +1 2>/dev/null)" ]; then return 0; fi
        rm -f "$file"
      done
      return 1
    }
    trap 'rm -rf "$tmp" "$stage"; rm -f "$mine"; rmdir "$lock" 2>/dev/null || true' EXIT
    tries=0
    while :; do
      # The one that is waited for has done it.
      [ -x "$bin" ] && exit 0
      if ! held_by_another; then
        if mkdir -p "$lock" 2>/dev/null && { : > "$mine"; } 2>/dev/null && ! held_by_another; then break; fi
        rm -f "$mine"
      fi
      tries=$((tries + 1))
      if [ "$tries" -gt 900 ]; then
        echo "ensure-runtime: cannot take the lock $lock (process ${holder:-unknown})" >&2
        exit 1
      fi
      # Not in step with another call that gave way at the same time.
      sleep "0.$((RANDOM % 20 + 10))"
    done
    [ -x "$bin" ] && exit 0
    
    mkdir -p "$home/bin" "$home/libs" "$home/guest-bin"
    # A stale firmware marker (Docker netfilter, eBPF sensor) would keep a capability
    # advertised for firmware without the overlay; the bundle carries the ones that
    # apply. The replaced audit overlay's marker enables nothing: removed too.
    stale=""
    for marker in docker-netfilter activity-ebpf activity-audit; do
      [ -f "$stage/libs/libkrunfw.$marker" ] || stale="$stale $marker"
    done
    (cd "$stage" && find . ! -type d ! -path ./bin/nanosb-runtime) | while IFS= read -r file; do
      mkdir -p "$home/$(dirname "$file")"
      mv -f "$stage/$file" "$home/$file"
    done
    for marker in $stale; do rm -f "$home/libs/libkrunfw.$marker"; done
    mv -f "$stage/bin/nanosb-runtime" "$bin"
    
    [ -x "$bin" ] || { echo "ensure-runtime: install failed ($bin not executable)" >&2; exit 1; }
    echo "ensure-runtime: installed $ver into $home" >&2
    exit 0
  BASH

  # Embedded Windows provisioner, written to a temp .ps1 when no script is
  # found on Windows. Kept in sync with scripts/sdk/ensure-runtime.ps1
  # (test/test_runtime.rb checks both embedded copies).
  EMBEDDED_PROVISIONER_PS1 = <<~'PS1'
    # ensure-runtime.ps1 - provision the nanosandbox runtime on Windows.
    #
    # The Windows counterpart of ensure-runtime.sh. Ensures the runtime
    # (nanosb-runtime.exe helper + krun.dll + libkrunfw.dll + krun-init +
    # gvproxy.exe + exec-agent, all in bin\) is present under $NANOSB_HOME,
    # downloading and verifying nanosandbox-runtime-windows-amd64.zip from the
    # release if necessary. Idempotent: exits 0 silently when the helper exists.
    # Invoked by each SDK's ManagedRuntime on Windows when the helper is not found:
    #
    #   powershell.exe -NoProfile -NonInteractive -ExecutionPolicy Bypass -File ensure-runtime.ps1
    #
    # Config (env):
    #   NANOSB_HOME              install root (default %USERPROFILE%\.nanosandbox)
    #   NANOSB_VERSION           runtime version to install (required to download)
    #   NANOSB_RUNTIME_URL       release base URL (default the GitHub release)
    #   NANOSB_RUNTIME_SHA256    expected sha256 of the bundle (default: the checksum
    #                            published beside it, <bundle>.sha256)
    #   NANOSB_OFFLINE=1         never download (fail if missing)
    #
    # Needs no administrator rights; works on Windows PowerShell 5.1 and 7. No
    # commands of modules that load on demand (Get-FileHash, Expand-Archive): started
    # by a program that runs in PowerShell 7, 5.1 inherits its PSModulePath, finds the
    # modules of 7 first and can't load them.
    $ErrorActionPreference = 'Stop'
    $ProgressPreference = 'SilentlyContinue'

    function Fail([string]$msg) {
      [Console]::Error.WriteLine("ensure-runtime: $msg")
      exit 1
    }

    function Get-Sha256([string]$path) {
      $sha = [Security.Cryptography.SHA256]::Create()
      $file = [IO.File]::OpenRead($path)
      try {
        return [BitConverter]::ToString($sha.ComputeHash($file)).Replace('-', '').ToLowerInvariant()
      } finally {
        $file.Dispose()
        $sha.Dispose()
      }
    }

    # Unpack; nothing outside $into.
    function Expand-Zip([string]$path, [string]$into) {
      [void][Reflection.Assembly]::Load('System.IO.Compression.FileSystem, Version=4.0.0.0, Culture=neutral, PublicKeyToken=b77a5c561934e089')
      $sep = [string][IO.Path]::DirectorySeparatorChar
      $root = [IO.Path]::GetFullPath($into).TrimEnd($sep) + $sep
      $archive = [IO.Compression.ZipFile]::OpenRead($path)
      try {
        $files = [Collections.ArrayList]::new()
        foreach ($entry in $archive.Entries) {
          $to = [IO.Path]::GetFullPath([IO.Path]::Combine($root, $entry.FullName.Replace([char]92, [char]47)))
          if (-not $to.StartsWith($root, [StringComparison]::OrdinalIgnoreCase)) {
            Fail "the bundle has a file outside its folder: $($entry.FullName)"
          }
          if (-not $to.EndsWith($sep)) { [void]$files.Add(@($entry, $to)) }
        }
        foreach ($file in $files) {
          [void][IO.Directory]::CreateDirectory([IO.Path]::GetDirectoryName($file[1]))
          [IO.Compression.ZipFileExtensions]::ExtractToFile($file[0], $file[1], $true)
        }
      } finally {
        $archive.Dispose()
      }
    }

    # Rename $file, which is in $from, to its place in $into, over what is there.
    function Move-File([string]$file, [string]$from, [string]$into) {
      $to = [IO.Path]::Combine($into, $file.Substring($from.Length + 1))
      [void][IO.Directory]::CreateDirectory([IO.Path]::GetDirectoryName($to))
      [IO.File]::Delete($to)
      [IO.File]::Move($file, $to)
    }

    # The file $path as a lock: gone with whoever holds it.
    function Enter-Lock([string]$path) {
      foreach ($try in 1..300) {
        try {
          return [IO.FileStream]::new($path, [IO.FileMode]::OpenOrCreate, [IO.FileAccess]::ReadWrite,
            [IO.FileShare]::None, 1, [IO.FileOptions]::DeleteOnClose)
        } catch {
          $e = $_.Exception.GetBaseException()
          # 32, 33: somebody has it. 5: it is just being deleted, or can't be made.
          $code = $e.HResult -band 0xFFFF
          if (-not ($code -eq 32 -or $code -eq 33 -or ($code -eq 5 -and $try -le 10))) {
            Fail "cannot make the lock $path ($($e.Message))"
          }
          [Threading.Thread]::Sleep(200)
        }
      }
      Fail "another call is installing the runtime and does not end ($path)"
    }

    $home_ = $env:NANOSB_HOME
    if ([string]::IsNullOrEmpty($home_)) {
      $profileDir = $env:USERPROFILE
      if ([string]::IsNullOrEmpty($profileDir)) { $profileDir = [IO.Path]::GetTempPath() }
      $home_ = Join-Path $profileDir '.nanosandbox'
    }
    $binDir = Join-Path $home_ 'bin'
    $bin = Join-Path $binDir 'nanosb-runtime.exe'

    # Already installed -> done.
    if (Test-Path -LiteralPath $bin -PathType Leaf) { exit 0 }

    $ver = $env:NANOSB_VERSION
    if ([string]::IsNullOrEmpty($ver)) {
      Fail "runtime missing at $bin and NANOSB_VERSION is not set"
    }
    if ($env:NANOSB_OFFLINE -eq '1') {
      Fail 'runtime missing and NANOSB_OFFLINE=1'
    }

    $arch = $env:PROCESSOR_ARCHITEW6432
    if ([string]::IsNullOrEmpty($arch)) { $arch = $env:PROCESSOR_ARCHITECTURE }
    if ($arch -ne 'AMD64') { Fail "unsupported architecture $arch (windows-amd64 only)" }

    $base = $env:NANOSB_RUNTIME_URL
    if ([string]::IsNullOrEmpty($base)) { $base = 'https://github.com/nanosandboxai/nanosandbox/releases/download' }
    $asset = 'nanosandbox-runtime-windows-amd64.zip'
    $url = "$($base.TrimEnd('/'))/v$ver/$asset"

    $tmp = Join-Path ([IO.Path]::GetTempPath()) ("nanosb-ensure-" + [Guid]::NewGuid().ToString('N'))
    New-Item -ItemType Directory -Path $tmp | Out-Null
    $stage = $null
    $lock = $null
    try {
      $zip = Join-Path $tmp $asset
      # TLS 1.2 for Windows PowerShell 5.1 on older .NET defaults.
      [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12

      # The bundle is installed only if it has the expected sha256: the caller's,
      # else the one published beside it.
      $want = "$env:NANOSB_RUNTIME_SHA256".Trim()
      if ($want -eq '') {
        try {
          Invoke-WebRequest -UseBasicParsing -Uri "$url.sha256" -OutFile "$zip.sha256"
        } catch {
          Fail "cannot get the runtime's checksum $url.sha256 ($($_.Exception.Message)); without it, set NANOSB_RUNTIME_SHA256 to the sha256 of $asset"
        }
        $want = "$(Get-Content -LiteralPath "$zip.sha256" -TotalCount 1)".Trim().Split(' ')[0]
      }
      if ($want -notmatch '^[0-9a-fA-F]{64}$') {
        Fail "no sha256 in NANOSB_RUNTIME_SHA256 or $url.sha256; set NANOSB_RUNTIME_SHA256 to the sha256 of $asset"
      }

      [Console]::Error.WriteLine("ensure-runtime: downloading $url")
      try {
        Invoke-WebRequest -UseBasicParsing -Uri $url -OutFile $zip
      } catch {
        Fail "download failed: $($_.Exception.Message)"
      }

      $got = Get-Sha256 $zip
      if ($got -ne $want.ToLowerInvariant()) {
        Fail "sha256 mismatch for $url (expected $want, got $got)"
      }

      # Unpacked beside its place and renamed into it, the helper last: a full disk or
      # a kill in the middle leaves no half of a runtime that the next call takes for
      # installed.
      New-Item -ItemType Directory -Force -Path $binDir | Out-Null
      foreach ($left in [IO.Directory]::GetDirectories($home_, '.ensure-runtime-*')) {
        if ([IO.Directory]::GetCreationTimeUtc($left) -lt [DateTime]::UtcNow.AddHours(-1)) {
          Remove-Item -LiteralPath $left -Recurse -Force -ErrorAction SilentlyContinue
        }
      }
      $stage = [IO.Path]::GetFullPath([IO.Path]::Combine($home_, '.ensure-runtime-' + [Guid]::NewGuid().ToString('N')))
      Expand-Zip $zip $stage
      $helper = [IO.Path]::Combine($stage, 'bin', 'nanosb-runtime.exe')
      if (-not [IO.File]::Exists($helper)) { Fail "install failed (no bin\nanosb-runtime.exe in $asset)" }

      # One call at a time puts its files in place; one that comes after another has
      # done so leaves them: a helper that runs can't be replaced.
      $lock = Enter-Lock ([IO.Path]::Combine($home_, '.ensure-runtime.lock'))
      if (Test-Path -LiteralPath $bin -PathType Leaf) { exit 0 }
      # A stale Docker-netfilter marker would keep bridge networking advertised for
      # firmware without the overlay; the bundle carries one when it applies.
      $marker = [IO.Path]::Combine('bin', 'libkrunfw.docker-netfilter')
      $stale = -not [IO.File]::Exists([IO.Path]::Combine($stage, $marker))
      foreach ($file in [IO.Directory]::GetFiles($stage, '*', [IO.SearchOption]::AllDirectories)) {
        if ($file -ne $helper) { Move-File $file $stage $home_ }
      }
      if ($stale) { [IO.File]::Delete([IO.Path]::Combine($home_, $marker)) }
      Move-File $helper $stage $home_
    } catch {
      $why = $_.Exception.Message
      # (An installer that knows no lock can have been faster.)
      if (Test-Path -LiteralPath $bin -PathType Leaf) { exit 0 }
      Fail "install failed: $why"
    } finally {
      Remove-Item -LiteralPath $tmp -Recurse -Force -ErrorAction SilentlyContinue
      if ($lock) { $lock.Dispose() }
      if ($stage) { Remove-Item -LiteralPath $stage -Recurse -Force -ErrorAction SilentlyContinue }
    }

    if (-not (Test-Path -LiteralPath $bin -PathType Leaf)) { Fail "install failed ($bin missing)" }
    [Console]::Error.WriteLine("ensure-runtime: installed $ver into $home_")
    exit 0
  PS1

  def self.windows_flag(windows)
    windows.nil? ? windows? : windows
  end

  # File name of the helper: `nanosb-runtime.exe` on Windows.
  def self.runtime_bin_name(windows: nil)
    windows_flag(windows) ? "nanosb-runtime.exe" : "nanosb-runtime"
  end

  # `$NANOSB_HOME`, defaulting to `~/.nanosandbox` (on Windows
  # `%USERPROFILE%\.nanosandbox`).
  def self.nanosb_home(windows: nil, env: ENV)
    home = env["NANOSB_HOME"]
    return home if home && !home.empty?

    if windows_flag(windows)
      profile = env["USERPROFILE"]
      profile = Dir.home if profile.nil? || profile.empty?
      return File.join(profile, ".nanosandbox")
    end
    File.join(Dir.home, ".nanosandbox")
  end

  # First `name` on PATH (`;`-separated on Windows), or nil.
  def self.which(name, windows: nil, env: ENV)
    sep = windows_flag(windows) ? ";" : ":"
    (env["PATH"] || "").split(sep).each do |dir|
      next if dir.empty?

      dir = dir.delete('"') if windows_flag(windows)
      cand = File.join(dir, name)
      # A Windows host has no execute bit, whatever lookup rules are asked for.
      return cand if File.file?(cand) && (windows_flag(windows) || Gem.win_platform? || File.executable?(cand))
    end
    nil
  end

  # Locate the nanosb-runtime helper, in order of preference:
  # `NANOSB_RUNTIME_BIN` -> `$NANOSB_HOME/bin` -> `PATH` -> the repo
  # `target/debug` (`nanosb-runtime.exe` on Windows).
  def self.find_runtime_bin(windows: nil, env: ENV)
    name = runtime_bin_name(windows: windows)
    explicit = env["NANOSB_RUNTIME_BIN"]
    return explicit if explicit && !explicit.empty? && File.exist?(explicit)

    candidate = File.join(nanosb_home(windows: windows, env: env), "bin", name)
    return candidate if File.exist?(candidate)

    found = which(name, windows: windows, env: env)
    return found if found

    repo = File.expand_path("../../../..", __dir__) # lib/nanosandbox/runtime.rb -> repo root
    dev = File.join(repo, "target", "debug", name)
    return dev if File.exist?(dev)

    nil
  end

  # `ensure-runtime.ps1` on Windows, else `ensure-runtime.sh`.
  def self.provisioner_file(windows: nil)
    windows_flag(windows) ? "ensure-runtime.ps1" : "ensure-runtime.sh"
  end

  def self.embedded_provisioner(windows: nil)
    windows_flag(windows) ? EMBEDDED_PROVISIONER_PS1 : EMBEDDED_PROVISIONER
  end

  # Locate the provisioner script, in order of preference:
  # `NANOSB_PROVISIONER` -> the repo `scripts/sdk/` -> next to this file.
  def self.find_provisioner(windows: nil, env: ENV)
    explicit = env["NANOSB_PROVISIONER"]
    return explicit if explicit && !explicit.empty? && File.exist?(explicit)

    script = provisioner_file(windows: windows)
    here = File.expand_path(__dir__)
    parent = here
    while parent != File.dirname(parent)
      cand = File.join(parent, "scripts", "sdk", script)
      return cand if File.exist?(cand)

      parent = File.dirname(parent)
    end

    side = File.join(here, script)
    return side if File.exist?(side)

    nil
  end

  # `%SystemRoot%\System32\WindowsPowerShell\v1.0\powershell.exe`.
  def self.windows_powershell(env: ENV)
    root = env["SystemRoot"] || env["SYSTEMROOT"]
    root = "C:\\Windows" if root.nil? || root.empty?
    root.sub(%r{[\\/]+\z}, "") + "\\System32\\WindowsPowerShell\\v1.0\\powershell.exe"
  end

  # The command line that runs the provisioner `script`.
  def self.provisioner_command(script, windows: nil, env: ENV)
    if windows_flag(windows)
      [windows_powershell(env: env), "-NoProfile", "-NonInteractive",
       "-ExecutionPolicy", "Bypass", "-File", script]
    else
      ["bash", script]
    end
  end

  # Environment for the provisioner child process: the caller's environment with
  # NANOSB_VERSION pinned to the SDK's own version when the user has not provided
  # one, so `gem install nanosandbox-sdk -v 0.3.0` provisions the matching
  # runtime v0.3.0. A user-provided NANOSB_VERSION is never overridden.
  def self.provisioner_env(env: ENV)
    out = {}
    out["NANOSB_VERSION"] = Nanosandbox::VERSION if env["NANOSB_VERSION"].nil? || env["NANOSB_VERSION"].empty?
    out
  end

  def self.run_provisioner(windows: nil)
    script = find_provisioner(windows: windows)
    if script
      system(provisioner_env, *provisioner_command(script, windows: windows))
      raise "nanosb-runtime provisioner failed (#{script})" unless $?.success?

      return
    end

    # No script on disk (installed gem): run the embedded copy from a private
    # temp dir (closed before the interpreter opens it, which Windows needs).
    Dir.mktmpdir("nanosandbox-ensure-") do |dir|
      path = File.join(dir, provisioner_file(windows: windows))
      File.open(path, "wb") { |f| f.write(embedded_provisioner(windows: windows)) }
      system(provisioner_env, *provisioner_command(path, windows: windows))
      raise "nanosb-runtime provisioner failed" unless $?.success?
    end
  end

  # Return the helper path, provisioning it (download+verify) if missing.
  def self.ensure_runtime
    found = find_runtime_bin
    return found if found

    run_provisioner
    find_runtime_bin
  end

  # The endpoint the managed helper serves in `dir`: `<dir>/helper.sock`
  # (`<dir>\helper.sock` on Windows, a named pipe plus its endpoint file).
  def self.helper_endpoint(dir, windows: nil)
    path = File.join(dir, "helper.sock")
    windows_flag(windows) ? path.tr("/", "\\") : path
  end

  # Signal that stops the helper: TERM, or KILL (TerminateProcess) on Windows.
  def self.stop_signal(windows: nil)
    windows_flag(windows) ? "KILL" : "TERM"
  end

  # A running nanosb-runtime helper on a private endpoint.
  class ManagedRuntime
    attr_reader :dir, :socket, :pid

    def initialize(binary: nil, wait_secs: 15)
      @binary = binary || Nanosandbox.ensure_runtime
      unless @binary
        raise "nanosb-runtime not found and could not be provisioned; set " \
              "NANOSB_RUNTIME_BIN, or NANOSB_VERSION to allow auto-download"
      end

      @exited = false
      @closed = false
      @dir = Dir.mktmpdir("nanosb-e2e-")
      @socket = Nanosandbox.helper_endpoint(@dir)
      @pid = spawn(@binary, "serve", "--socket", @socket, out: File::NULL, err: File::NULL)
      deadline = Time.now + wait_secs
      until File.exist?(@socket)
        if Time.now > deadline
          close
          raise "timed out waiting for the helper endpoint #{@socket}"
        end
        unless alive?
          close
          raise "nanosb-runtime exited before opening its endpoint"
        end

        sleep 0.05
      end
    end

    # Whether the helper process is still running (reaps it once exited).
    def alive?
      return false if @exited

      if Process.waitpid(@pid, Process::WNOHANG)
        @exited = true
        return false
      end
      true
    rescue SystemCallError
      @exited = true
      false
    end

    def close
      return if @closed

      @closed = true
      stop_process
      remove_dir
    end

    def self.open(**kwargs)
      rt = new(**kwargs)
      return rt unless block_given?

      begin
        yield rt
      ensure
        rt.close
      end
    end

    private

    def stop_process
      return unless alive?

      begin
        Process.kill(Nanosandbox.stop_signal, @pid)
      rescue SystemCallError
        nil
      end
      deadline = Time.now + 5
      sleep 0.05 while alive? && Time.now < deadline
      return unless alive?

      begin
        Process.kill("KILL", @pid)
        Process.wait(@pid)
      rescue SystemCallError
        nil
      end
      @exited = true
    end

    # Windows may hold the directory for a moment after the process exits.
    def remove_dir
      return unless @dir && File.directory?(@dir)

      20.times do
        begin
          FileUtils.remove_entry(@dir)
          return
        rescue SystemCallError
          sleep 0.1
        end
      end
      FileUtils.remove_entry(@dir, true)
    end
  end
end
