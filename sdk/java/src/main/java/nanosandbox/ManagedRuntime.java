package nanosandbox;

import java.io.IOException;
import java.io.InputStream;
import java.nio.file.Files;
import java.nio.file.InvalidPathException;
import java.nio.file.Path;
import java.nio.file.StandardCopyOption;
import java.util.Comparator;
import java.util.List;
import java.util.Map;
import java.util.concurrent.TimeUnit;
import java.util.stream.Stream;

/**
 * Managed nanosandbox runtime: locate the helper, spawn it, and connect.
 *
 * <p>Lets a Java SDK user manage real sandboxes without starting the helper by
 * hand. The helper ({@code nanosb-runtime serve}) owns the microVM lifecycle;
 * SDK calls are protocol messages over its Unix socket (on Windows, the named
 * pipe its endpoint path maps to; docs/protocol/protocol.md section 2.1).
 *
 * <p>If the helper is not installed, {@link #start()} provisions it: it runs the
 * shared {@code ensure-runtime.sh} provisioner, which downloads the per-platform
 * runtime bundle (nanosb-runtime + libkrunfw + gvproxy + exec-agent) from the
 * release, verifies it, and installs it under {@code $NANOSB_HOME}. The
 * provisioner is resolved from {@code NANOSB_PROVISIONER}, then the repository's
 * {@code scripts/sdk/ensure-runtime.sh}, then an embedded copy shipped with the
 * SDK.
 *
 * <p>On Windows the helper is {@code nanosb-runtime.exe} (looked up in
 * {@code NANOSB_RUNTIME_BIN}, {@code %NANOSB_HOME%\bin} with {@code NANOSB_HOME}
 * defaulting to {@code %USERPROFILE%\.nanosandbox}, {@code PATH}, then the repo
 * {@code target\debug}); the provisioner is {@code ensure-runtime.ps1} (the
 * same resolution order; the embedded copy is the resource
 * {@code nanosandbox/ensure-runtime.ps1}), run with {@code powershell.exe
 * -NoProfile -NonInteractive -ExecutionPolicy Bypass -File}.
 *
 * <p>Provisioning is configured by env: {@code NANOSB_VERSION} selects the
 * runtime version to download; when the user has not set it, the SDK pins it to
 * its own version ({@link #SDK_VERSION}), so a {@code 0.3.0} artifact provisions
 * runtime v0.3.0. Other knobs: {@code NANOSB_HOME}, {@code NANOSB_RUNTIME_URL},
 * {@code NANOSB_RUNTIME_SHA256}, and {@code NANOSB_OFFLINE=1} to never download.
 *
 * <pre>{@code
 * try (ManagedRuntime rt = ManagedRuntime.start()) {
 *   SandboxClient client = SandboxClient.connect(rt.socket.toString());
 *   Sandbox box = client.createWith(new SandboxBuilder("library/alpine:latest").withName("demo"));
 *   System.out.println(box.exec("echo", new String[]{"hi"}).getStr("stdout"));
 * }
 * }</pre>
 */
public final class ManagedRuntime implements AutoCloseable {
  /**
   * The SDK's own release version, used to pin the runtime version when the user
   * has not set {@code NANOSB_VERSION}, so {@code ai.nanosandbox:nanosandbox-sdk:0.3.0}
   * provisions the matching runtime v0.3.0. The Kotlin SDK reuses this class.
   */
  static final String SDK_VERSION = "0.4.0";

  private final Process proc;
  public final Path dir;
  public final Path socket;

  private ManagedRuntime(Process proc, Path dir, Path socket) {
    this.proc = proc;
    this.dir = dir;
    this.socket = socket;
  }

  /**
   * Locate the nanosb-runtime helper, in order of preference:
   * {@code NANOSB_RUNTIME_BIN}, {@code $NANOSB_HOME/bin} (default
   * {@code ~/.nanosandbox}; on Windows {@code %USERPROFILE%\.nanosandbox}),
   * {@code PATH}, then the repository's {@code target/debug}. On Windows the
   * helper is {@code nanosb-runtime.exe}.
   */
  public static String findRuntimeBin() {
    return findRuntimeBin(
        WindowsPipe.isWindows(),
        System.getenv(),
        System.getProperty("user.home"),
        Path.of("").toAbsolutePath());
  }

  /** {@link #findRuntimeBin()} with the OS, environment and directories given (tests). */
  static String findRuntimeBin(
      boolean windows, Map<String, String> env, String userHome, Path cwd) {
    String exe = runtimeExe(windows);
    String explicit = getenv(env, "NANOSB_RUNTIME_BIN", windows);
    if (explicit != null && !explicit.isEmpty() && Files.exists(Path.of(explicit))) {
      return explicit;
    }
    Path bundled = nanosbHome(windows, env, userHome).resolve("bin").resolve(exe);
    if (Files.exists(bundled)) {
      return bundled.toString();
    }
    String path = getenv(env, "PATH", windows);
    if (path != null) {
      for (String p : path.split(windows ? ";" : ":")) {
        if (p.isEmpty()) {
          continue;
        }
        Path c;
        try {
          c = Path.of(p, exe);
        } catch (InvalidPathException e) {
          continue;
        }
        if (windows ? Files.isRegularFile(c) : Files.isExecutable(c)) {
          return c.toString();
        }
      }
    }
    Path d = cwd;
    for (int i = 0; i < 8 && d != null; i++) {
      Path c = d.resolve("target").resolve("debug").resolve(exe);
      if (Files.exists(c)) {
        return c.toString();
      }
      d = d.getParent();
    }
    return null;
  }

  /** The helper's file name: {@code nanosb-runtime.exe} on Windows. */
  static String runtimeExe(boolean windows) {
    return windows ? "nanosb-runtime.exe" : "nanosb-runtime";
  }

  /**
   * The install root: {@code NANOSB_HOME}, else {@code .nanosandbox} under
   * {@code %USERPROFILE%} (Windows) or {@code user.home}.
   */
  static Path nanosbHome(boolean windows, Map<String, String> env, String userHome) {
    String home = getenv(env, "NANOSB_HOME", windows);
    if (home != null && !home.isEmpty()) {
      return Path.of(home);
    }
    String base = windows ? getenv(env, "USERPROFILE", true) : null;
    if (base == null || base.isEmpty()) {
      base = userHome;
    }
    return Path.of(base, ".nanosandbox");
  }

  /** Environment lookup; case-insensitive on Windows ({@code Path} vs {@code PATH}). */
  static String getenv(Map<String, String> env, String key, boolean windows) {
    String v = env.get(key);
    if (v != null || !windows) {
      return v;
    }
    for (Map.Entry<String, String> e : env.entrySet()) {
      if (e.getKey().equalsIgnoreCase(key)) {
        return e.getValue();
      }
    }
    return null;
  }

  /**
   * Embedded provisioner — shipped with the SDK so auto-provisioning works from
   * an installed package with no repo present. Kept in sync with
   * scripts/sdk/ensure-runtime.sh.
   */
  static final String EMBEDDED_PROVISIONER =
      """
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
          cosign verify-blob \\
            --signature "$tmp/$asset.sig" \\
            --certificate-identity-regexp 'https://github.com/nanosandboxai/.*' \\
            --certificate-oidc-issuer https://token.actions.githubusercontent.com \\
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

  /** Resource name of the embedded Windows provisioner (a copy of scripts/sdk/ensure-runtime.ps1). */
  static final String EMBEDDED_PROVISIONER_PS1 = "ensure-runtime.ps1";

  /**
   * Resolve the provisioner ({@code ensure-runtime.sh}; on Windows
   * {@code ensure-runtime.ps1}). Preference: the {@code NANOSB_PROVISIONER}
   * env var, then {@code scripts/sdk/ensure-runtime.*} relative to the
   * enclosing package/repo, then an embedded copy. Returns {@code null} only
   * when the embedded copy is the only option (handled by the caller).
   * Self-contained so the Kotlin SDK can reuse this class unchanged.
   */
  static String findProvisioner() {
    return findProvisioner(WindowsPipe.isWindows(), System.getenv(), Path.of("").toAbsolutePath());
  }

  /** {@link #findProvisioner()} with the OS, environment and directory given (tests). */
  static String findProvisioner(boolean windows, Map<String, String> env, Path cwd) {
    String explicit = getenv(env, "NANOSB_PROVISIONER", windows);
    if (explicit != null && !explicit.isEmpty() && Files.exists(Path.of(explicit))) {
      return explicit;
    }
    String name = windows ? "ensure-runtime.ps1" : "ensure-runtime.sh";
    Path here = cwd;
    for (int i = 0; i < 8 && here != null; i++) {
      Path cand = here.resolve("scripts").resolve("sdk").resolve(name);
      if (Files.exists(cand)) {
        return cand.toString();
      }
      here = here.getParent();
    }
    return null;
  }

  /**
   * The command that runs a provisioner script: {@code bash <script>}, or on
   * Windows {@code powershell.exe -NoProfile -NonInteractive -ExecutionPolicy
   * Bypass -File <script>} from {@code %SystemRoot%\System32}.
   */
  static List<String> provisionerCommand(boolean windows, String script, Map<String, String> env) {
    if (windows) {
      return PipeIdentity.powershellCommand(getenv(env, "SystemRoot", true), script);
    }
    return List.of("bash", script);
  }

  /** Run the provisioner (repo copy if found, else the embedded copy). */
  private static void runProvisioner() throws IOException {
    boolean windows = WindowsPipe.isWindows();
    String script = findProvisioner();
    if (script != null) {
      runScript(provisionerCommand(windows, script, System.getenv()));
      return;
    }
    Path tmp = Files.createTempFile("nanosandbox-ensure-", windows ? ".ps1" : ".sh");
    try {
      if (windows) {
        try (InputStream in = ManagedRuntime.class.getResourceAsStream(EMBEDDED_PROVISIONER_PS1)) {
          if (in == null) {
            throw new IOException("the embedded nanosandbox/" + EMBEDDED_PROVISIONER_PS1 + " is missing");
          }
          Files.copy(in, tmp, StandardCopyOption.REPLACE_EXISTING);
        }
      } else {
        Files.writeString(tmp, EMBEDDED_PROVISIONER);
      }
      runScript(provisionerCommand(windows, tmp.toString(), System.getenv()));
    } finally {
      Files.deleteIfExists(tmp);
    }
  }

  /** Run a provisioner command with NANOSB_VERSION pinned to the SDK version when unset. */
  private static void runScript(List<String> command) throws IOException {
    ProcessBuilder pb = new ProcessBuilder(command);
    Map<String, String> penv = pb.environment();
    if (penv.getOrDefault("NANOSB_VERSION", "").isEmpty()) {
      penv.put("NANOSB_VERSION", SDK_VERSION);
    }
    pb.inheritIO();
    Process proc = pb.start();
    try {
      if (!proc.waitFor(120, TimeUnit.SECONDS)) {
        proc.destroyForcibly();
        throw new IOException("ensure-runtime provisioning timed out");
      }
      if (proc.exitValue() != 0) {
        throw new IOException("ensure-runtime provisioning failed (exit " + proc.exitValue() + ")");
      }
    } catch (InterruptedException e) {
      proc.destroyForcibly();
      Thread.currentThread().interrupt();
      throw new IOException("interrupted while provisioning runtime", e);
    }
  }

  /** Return the helper path, provisioning it (download+verify) if missing. */
  static String ensureRuntime() throws IOException {
    String found = findRuntimeBin();
    if (found != null) {
      return found;
    }
    runProvisioner();
    return findRuntimeBin();
  }

  /** Start the helper on a private socket and wait for it to listen. */
  public static ManagedRuntime start() throws IOException {
    String bin = ensureRuntime();
    if (bin == null) {
      throw new IOException(
          "nanosb-runtime not found and could not be provisioned; set "
              + "NANOSB_RUNTIME_BIN, or NANOSB_VERSION to allow auto-download");
    }
    Path dir = Files.createTempDirectory("nanosb-e2e-");
    Path socket = dir.resolve("helper.sock");
    Process proc =
        new ProcessBuilder(bin, "serve", "--socket", socket.toString())
            .redirectOutput(ProcessBuilder.Redirect.DISCARD)
            .redirectError(ProcessBuilder.Redirect.DISCARD)
            .start();
    long deadline = System.currentTimeMillis() + 15_000;
    while (!Files.exists(socket)) {
      if (!proc.isAlive()) {
        deleteTree(dir);
        throw new IOException("nanosb-runtime exited before opening its socket");
      }
      if (System.currentTimeMillis() > deadline) {
        proc.destroyForcibly();
        deleteTree(dir);
        throw new IOException("timed out waiting for the helper socket");
      }
      try {
        Thread.sleep(50);
      } catch (InterruptedException e) {
        Thread.currentThread().interrupt();
      }
    }
    return new ManagedRuntime(proc, dir, socket);
  }

  @Override
  public void close() {
    proc.destroy();
    try {
      if (!proc.waitFor(5, TimeUnit.SECONDS)) {
        proc.destroyForcibly();
      }
    } catch (InterruptedException e) {
      Thread.currentThread().interrupt();
    }
    deleteTree(dir);
  }

  private static void deleteTree(Path dir) {
    if (dir == null || !Files.exists(dir)) {
      return;
    }
    try (Stream<Path> s = Files.walk(dir)) {
      s.sorted(Comparator.reverseOrder())
          .forEach(
              p -> {
                try {
                  Files.deleteIfExists(p);
                } catch (IOException ignored) {
                  // best effort
                }
              });
    } catch (IOException ignored) {
      // best effort
    }
  }
}