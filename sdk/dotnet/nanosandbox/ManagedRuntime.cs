using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.Threading;

/// <summary>
/// Managed nanosandbox runtime: locate the helper, spawn it, and connect.
///
/// Lets a .NET SDK user manage real sandboxes without starting the helper by
/// hand. The helper (<c>nanosb-runtime serve</c>) owns the microVM lifecycle;
/// SDK calls are protocol messages over its endpoint (a Unix socket, or on
/// Windows the named pipe of the endpoint path).
///
/// If the helper is not installed, <c>start()</c> provisions it: it runs the
/// shared provisioner (<c>ensure-runtime.sh</c> with bash, or on Windows
/// <c>ensure-runtime.ps1</c> with Windows PowerShell), which downloads the
/// per-platform runtime bundle (nanosb-runtime + libkrunfw + gvproxy +
/// exec-agent) from the release, verifies it, and installs it under
/// <c>$NANOSB_HOME</c>. This makes <c>dotnet add package Nanosandbox.Sdk</c>
/// the only step needed.
///
/// Provisioning is configured by env. <c>NANOSB_VERSION</c> selects the runtime
/// version to download; when the user has not set it, the SDK pins it to its
/// own version (read from the assembly), so a 0.4.0 package provisions runtime
/// v0.4.0. Other knobs: <c>NANOSB_HOME</c>, <c>NANOSB_RUNTIME_URL</c>,
/// <c>NANOSB_RUNTIME_SHA256</c>, and <c>NANOSB_OFFLINE=1</c> to never download.
/// </summary>
public sealed class ManagedRuntime : IDisposable {
    public Process Proc { get; }
    public String Dir { get; }
    public String Socket { get; }

    private ManagedRuntime(Process proc, String dir, String socket) {
        Proc = proc;
        Dir = dir;
        Socket = socket;
    }

    // OS decisions (pure; the `windows` flag makes them testable anywhere) ----

    /// <summary>The helper's file name: <c>nanosb-runtime.exe</c> on Windows.</summary>
    internal static String runtimeBinName(bool windows) {
        return windows ? "nanosb-runtime.exe" : "nanosb-runtime";
    }

    /// <summary>Join path segments with the separator of the target OS.</summary>
    internal static String join(bool windows, String a, params String[] rest) {
        // Pure string joins: the result must not depend on the host OS.
        String sep = windows ? "\\" : "/";
        String r = a;
        foreach (String s in rest) {
            bool ends = r.EndsWith("/", StringComparison.Ordinal)
                || (windows && r.EndsWith("\\", StringComparison.Ordinal));
            r = r.Length == 0 || ends ? r + s : r + sep + s;
        }
        return r;
    }

    /// <summary>The parent directory on the target OS, or null at a root.</summary>
    internal static String? parentDir(bool windows, String dir) {
        if (!windows) {
            String p = dir.Length > 1 ? dir.TrimEnd('/') : dir;
            int j = p.LastIndexOf('/');
            if (j < 0 || p == "/") {
                return null;
            }
            return j == 0 ? "/" : p.Substring(0, j);
        }
        String d = dir.TrimEnd('\\', '/');
        int i = d.LastIndexOfAny(new[] { '\\', '/' });
        if (i < 0) {
            return null;
        }
        if (i == 2 && d.Length > 1 && d[1] == ':') {
            return d.Length == 3 ? null : d.Substring(0, 3);
        }
        if (i <= 1) {
            return null; // \\server or \x
        }
        return d.Substring(0, i);
    }

    private static String? envOf(Func<String, String?> env, String key) {
        String? v = env(key);
        return String.IsNullOrEmpty(v) ? null : v;
    }

    /// <summary>
    /// The install root: <c>NANOSB_HOME</c>, else <c>%USERPROFILE%\.nanosandbox</c>
    /// on Windows and <c>~/.nanosandbox</c> elsewhere.
    /// </summary>
    internal static String nanosbHome(bool windows, Func<String, String?> env) {
        String? home = envOf(env, "NANOSB_HOME");
        if (home != null) {
            return home;
        }
        if (windows) {
            String profile = envOf(env, "USERPROFILE")
                ?? Environment.GetFolderPath(Environment.SpecialFolder.UserProfile);
            return join(true, profile, ".nanosandbox");
        }
        return Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.UserProfile), ".nanosandbox");
    }

    /// <summary>
    /// Locate the helper: <c>NANOSB_RUNTIME_BIN</c> → <c>$NANOSB_HOME/bin</c> →
    /// <c>PATH</c> → the repo <c>target/debug</c> above <paramref name="cwd"/>.
    /// </summary>
    internal static String? findRuntimeBin(bool windows, Func<String, String?> env, Func<String, bool> exists, String cwd) {
        String? explicitBin = envOf(env, "NANOSB_RUNTIME_BIN");
        if (explicitBin != null && exists(explicitBin)) {
            return explicitBin;
        }
        String name = runtimeBinName(windows);
        String bundled = join(windows, nanosbHome(windows, env), "bin", name);
        if (exists(bundled)) {
            return bundled;
        }
        String? path = envOf(env, "PATH");
        if (path != null) {
            foreach (String raw in path.Split(windows ? ';' : ':')) {
                String p = windows ? raw.Trim().Trim('"') : raw;
                if (p.Length == 0) {
                    continue;
                }
                String c = join(windows, p, name);
                if (exists(c)) {
                    return c;
                }
            }
        }
        String? dir = cwd;
        for (int i = 0; i < 8 && dir != null; i++) {
            String candidate = join(windows, dir, "target", "debug", name);
            if (exists(candidate)) {
                return candidate;
            }
            dir = parentDir(windows, dir);
        }
        return null;
    }

    /// <summary>Locate the nanosb-runtime helper, in order of preference.</summary>
    public static String? findRuntimeBin() {
        return findRuntimeBin(OperatingSystem.IsWindows(), Environment.GetEnvironmentVariable, File.Exists,
            Directory.GetCurrentDirectory());
    }

    /// <summary><c>%SystemRoot%\System32\WindowsPowerShell\v1.0\powershell.exe</c>.</summary>
    internal static String windowsPowerShell(Func<String, String?> env) {
        String root = envOf(env, "SystemRoot") ?? envOf(env, "SYSTEMROOT") ?? "C:\\Windows";
        return root.TrimEnd('\\', '/') + "\\System32\\WindowsPowerShell\\v1.0\\powershell.exe";
    }

    /// <summary>The command line (program + arguments) that runs a provisioner script.</summary>
    internal static List<String> provisionerCommand(String script, bool windows, Func<String, String?> env) {
        if (windows) {
            return new List<String> {
                windowsPowerShell(env), "-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-File", script,
            };
        }
        return new List<String> { "bash", script };
    }

    /// <summary>The provisioner's file name: <c>ensure-runtime.ps1</c> on Windows.</summary>
    internal static String provisionerName(bool windows) {
        return windows ? "ensure-runtime.ps1" : "ensure-runtime.sh";
    }

    /// <summary>The embedded provisioner for the target OS.</summary>
    internal static String embeddedProvisioner(bool windows) {
        return windows ? EmbeddedProvisionerPs1 : EmbeddedProvisioner;
    }

    /// <summary>
    /// Embedded provisioners — shipped with the SDK so auto-provisioning works
    /// from an installed package with no repo present. Kept in sync with
    /// scripts/sdk/ensure-runtime.sh and scripts/sdk/ensure-runtime.ps1
    /// (checked by the unit tests).
    /// </summary>
    internal const String EmbeddedProvisioner = """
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

        """;

    internal const String EmbeddedProvisionerPs1 = """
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

        """;

    /// <summary>
    /// Resolve the provisioner script. Preference: the NANOSB_PROVISIONER env
    /// var, then scripts/sdk/ensure-runtime.{sh,ps1} above
    /// <paramref name="baseDir"/> (the enclosing package/repo); null means
    /// "use the embedded copy".
    /// </summary>
    internal static String? findProvisioner(bool windows, Func<String, String?> env, Func<String, bool> exists, String? baseDir) {
        String? explicitScript = envOf(env, "NANOSB_PROVISIONER");
        if (explicitScript != null && exists(explicitScript)) {
            return explicitScript;
        }
        String? dir = baseDir;
        for (int i = 0; i < 8 && dir != null; i++) {
            String candidate = join(windows, dir, "scripts", "sdk", provisionerName(windows));
            if (exists(candidate)) {
                return candidate;
            }
            dir = parentDir(windows, dir);
        }
        return null;
    }

    /// <summary>
    /// Run the provisioner (repo copy if found, else the embedded copy written
    /// to a temp file) to download+verify+install the runtime under
    /// $NANOSB_HOME. Inherits the process environment, so NANOSB_HOME /
    /// NANOSB_VERSION / NANOSB_RUNTIME_URL / NANOSB_OFFLINE /
    /// NANOSB_RUNTIME_SHA256 flow through to the script. <paramref name="run"/>
    /// executes a command line and returns its exit code.
    /// </summary>
    internal static void runProvisioner(bool windows, String? script, Func<List<String>, int> run) {
        if (script != null) {
            check(run(provisionerCommand(script, windows, Environment.GetEnvironmentVariable)), windows);
            return;
        }
        String ext = windows ? ".ps1" : ".sh";
        String tmp = Path.Combine(Path.GetTempPath(), "nanosandbox-ensure-" + Guid.NewGuid().ToString("N") + ext);
        try {
            File.WriteAllText(tmp, embeddedProvisioner(windows));
            check(run(provisionerCommand(tmp, windows, Environment.GetEnvironmentVariable)), windows);
        } finally {
            try {
                File.Delete(tmp);
            } catch {
                // best effort
            }
        }
    }

    private static void check(int exitCode, bool windows) {
        if (exitCode != 0) {
            throw new InvalidOperationException(
                "nanosb-runtime provisioning failed (" + provisionerName(windows) + " exited " + exitCode + ")");
        }
    }

    /// <summary>
    /// The SDK's own release version, read from the assembly. Used to pin the
    /// runtime version when the user has not set NANOSB_VERSION, so a 0.4.0
    /// package provisions the matching runtime v0.4.0.
    /// </summary>
    internal static String sdkVersion() {
        var v = typeof(ManagedRuntime).Assembly.GetName().Version;
        return v == null ? "0.4.0" : v.ToString(3);
    }

    /// <summary>Start a command line, pinning NANOSB_VERSION, and return its exit code.</summary>
    private static int runCommand(List<String> cmd) {
        var psi = new ProcessStartInfo(cmd[0]) { UseShellExecute = false };
        for (int i = 1; i < cmd.Count; i++) {
            psi.ArgumentList.Add(cmd[i]);
        }
        if (!psi.Environment.TryGetValue("NANOSB_VERSION", out var v) || String.IsNullOrEmpty(v)) {
            psi.Environment["NANOSB_VERSION"] = sdkVersion();
        }
        using var proc = Process.Start(psi)
            ?? throw new InvalidOperationException("cannot start " + cmd[0]);
        proc.WaitForExit();
        return proc.ExitCode;
    }

    /// <summary>Return the helper path, provisioning it (download+verify) if missing.</summary>
    private static String? ensureRuntime() {
        var found = findRuntimeBin();
        if (found != null) {
            return found;
        }
        bool windows = OperatingSystem.IsWindows();
        runProvisioner(windows,
            findProvisioner(windows, Environment.GetEnvironmentVariable, File.Exists, AppContext.BaseDirectory),
            runCommand);
        return findRuntimeBin();
    }

    /// <summary>
    /// The private directory the helper's endpoint lives in. POSIX keeps it
    /// under /tmp (a Unix socket path must fit in sun_path, ~104 bytes);
    /// Windows uses the user's temp directory (the endpoint is a named pipe
    /// plus a marker file, with no length limit).
    /// </summary>
    internal static String endpointDir(bool windows) {
        String name = "nanosb-e2e-" + Guid.NewGuid().ToString("N").Substring(0, 8);
        return windows ? Path.Combine(Path.GetTempPath(), name) : "/tmp/" + name;
    }

    /// <summary>
    /// Stop the helper. On Windows only the helper itself is terminated (it
    /// owns and stops its VM processes); elsewhere the whole process tree.
    /// </summary>
    internal static bool killEntireTree(bool windows) {
        return !windows;
    }

    /// <summary>Start the helper on a private endpoint and wait for it to listen.</summary>
    public static ManagedRuntime start() {
        var bin = ensureRuntime();
        if (bin == null) {
            throw new InvalidOperationException(
                "nanosb-runtime not found and could not be provisioned; set " +
                "NANOSB_RUNTIME_BIN, or NANOSB_VERSION to allow auto-download");
        }
        bool windows = OperatingSystem.IsWindows();
        var dir = endpointDir(windows);
        Directory.CreateDirectory(dir);
        var socket = Path.Combine(dir, "helper.sock");
        var psi = new ProcessStartInfo(bin) { UseShellExecute = false };
        psi.ArgumentList.Add("serve");
        psi.ArgumentList.Add("--socket");
        psi.ArgumentList.Add(socket);
        Process proc;
        try {
            proc = Process.Start(psi) ?? throw new InvalidOperationException("cannot start " + bin);
        } catch {
            tryDelete(dir);
            throw;
        }
        var deadline = DateTime.UtcNow + TimeSpan.FromSeconds(15);
        // On Windows the endpoint file appears once the pipe exists (§2.1).
        while (!File.Exists(socket)) {
            if (proc.HasExited) {
                tryDelete(dir);
                throw new InvalidOperationException("nanosb-runtime exited before opening its socket");
            }
            if (DateTime.UtcNow > deadline) {
                try {
                    proc.Kill(killEntireTree(windows));
                    proc.WaitForExit(5000);
                } catch {
                    // best effort
                }
                tryDelete(dir);
                throw new InvalidOperationException("timed out waiting for the helper socket");
            }
            Thread.Sleep(50);
        }
        return new ManagedRuntime(proc, dir, socket);
    }

    private static void tryDelete(String dir) {
        try {
            Directory.Delete(dir, true);
        } catch {
            // best effort
        }
    }

    public void Dispose() {
        try {
            if (!Proc.HasExited) {
                Proc.Kill(killEntireTree(OperatingSystem.IsWindows()));
                Proc.WaitForExit(5000);
            }
        } catch {
            // best effort
        }
        tryDelete(Dir);
    }
}
