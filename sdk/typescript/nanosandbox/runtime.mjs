// Managed nanosandbox runtime: locate the helper, spawn it, and connect.
//
// Lets a TypeScript SDK user manage real sandboxes without starting the helper
// by hand. The helper (`nanosb-runtime serve`) owns the microVM lifecycle; SDK
// calls are protocol messages over its Unix socket (a named pipe on Windows,
// docs/protocol/protocol.md section 2.1).
//
//   const rt = await ManagedRuntime.start();
//   const client = await SandboxClient.connect(rt.socket);
//   const box = await client.create({ image: "library/alpine:latest", name: "demo" });
//   await rt.close();
//
// If the helper is not installed, `ManagedRuntime.start()` provisions it: it
// runs the shared `ensure-runtime.sh` provisioner (on Windows
// `ensure-runtime.ps1` with Windows PowerShell), which downloads the
// per-platform runtime bundle (nanosb-runtime + libkrunfw + gvproxy +
// exec-agent; on Windows also krun.dll + krun-init) from the release, verifies
// it, and installs it under `$NANOSB_HOME` (default `~/.nanosandbox`, on
// Windows `%USERPROFILE%\.nanosandbox`). This makes `npm install
// nanosandbox-sdk` the only step needed.
//
// Provisioning is configured by env. `NANOSB_VERSION` selects the runtime
// version to download; when the user has not set it, the SDK pins it to its own
// version (read from the package manifest), so `npm install
// nanosandbox-sdk@0.3.0` provisions runtime v0.3.0. Other knobs:
// `NANOSB_HOME`, `NANOSB_RUNTIME_URL`, `NANOSB_RUNTIME_SHA256`, and
// `NANOSB_OFFLINE=1` to never download.

import { spawn, execFile } from "node:child_process";
import { accessSync, constants as fsConstants, existsSync, statSync } from "node:fs";
import { mkdtemp, rm, writeFile } from "node:fs/promises";
import { homedir, tmpdir } from "node:os";
import { dirname, join, posix, win32 } from "node:path";
import { fileURLToPath } from "node:url";
import { promisify } from "node:util";

import { ENSURE_RUNTIME_PS1 } from "./ensure-runtime-ps1.mjs";
import { sdkVersion } from "./version.mjs";
import { powershellCommand } from "./winpipe.mjs";

const execFileAsync = promisify(execFile);
const __dirname = dirname(fileURLToPath(import.meta.url));
// The repository root when the SDK runs from a checkout (for target/debug).
const REPO_ROOT = join(__dirname, "..", "..", "..");

// Embedded provisioner — shipped with the SDK so auto-provisioning works from an
// installed package with no repo present. Kept in sync with
// scripts/sdk/ensure-runtime.sh (tests/runtime.test.mjs). The Windows copy is
// ensure-runtime-ps1.mjs.
export const EMBEDDED_PROVISIONER = `#!/usr/bin/env bash
#
# ensure-runtime.sh — provision the nanosandbox runtime.
#
# Ensures the slim runtime (nanosb-runtime helper + libkrunfw + gvproxy +
# exec-agent) is present under \$NANOSB_HOME, downloading + verifying it from the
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

home="\${NANOSB_HOME:-\$HOME/.nanosandbox}"
bin="\$home/bin/nanosb-runtime"

# Already installed → done.
[ -x "\$bin" ] && exit 0

ver="\${NANOSB_VERSION:-}"
if [ -z "\$ver" ]; then
  echo "ensure-runtime: runtime missing at \$bin and NANOSB_VERSION is not set" >&2
  exit 1
fi
if [ "\${NANOSB_OFFLINE:-0}" = "1" ]; then
  echo "ensure-runtime: runtime missing and NANOSB_OFFLINE=1" >&2
  exit 1
fi

os="\$(uname -s)"
arch="\$(uname -m)"
case "\$os" in Darwin) os=darwin ;; Linux) os=linux ;; *) echo "ensure-runtime: unsupported OS \$os" >&2; exit 1 ;; esac
case "\$arch" in arm64 | aarch64) arch=arm64 ;; x86_64 | amd64) arch=x86_64 ;; *) echo "ensure-runtime: unsupported arch \$arch" >&2; exit 1 ;; esac

base="\${NANOSB_RUNTIME_URL:-https://github.com/nanosandboxai/nanosandbox/releases/download}"
asset="nanosandbox-runtime-\${os}-\${arch}.tar.gz"
url="\$base/v\${ver}/\${asset}"

tmp="\$(mktemp -d)"
trap 'rm -rf "\$tmp"' EXIT

# The bundle is installed only if it has the expected sha256: the caller's, else
# the one published beside it.
want="\${NANOSB_RUNTIME_SHA256:-}"
if [ -z "\$want" ]; then
  curl -fsSL -o "\$tmp/\$asset.sha256" "\$url.sha256" || {
    echo "ensure-runtime: cannot get the runtime's checksum \$url.sha256; without it, set NANOSB_RUNTIME_SHA256 to the sha256 of \$asset" >&2
    exit 1
  }
  want="\$(awk 'NR == 1 { print \$1 }' "\$tmp/\$asset.sha256")"
fi
want="\$(printf '%s' "\$want" | tr -d '[:space:]' | tr 'A-F' 'a-f')"
case "\$want" in *[!0-9a-f]*) want="" ;; esac
[ "\${#want}" -eq 64 ] || {
  echo "ensure-runtime: no sha256 in NANOSB_RUNTIME_SHA256 or \$url.sha256; set NANOSB_RUNTIME_SHA256 to the sha256 of \$asset" >&2
  exit 1
}

echo "ensure-runtime: downloading \$url" >&2
curl -fsSL -o "\$tmp/\$asset" "\$url"

if command -v sha256sum >/dev/null 2>&1; then
  got="\$(sha256sum "\$tmp/\$asset" | awk '{print \$1}')"
else
  got="\$(shasum -a 256 "\$tmp/\$asset" | awk '{print \$1}')"
fi
[ "\$got" = "\$want" ] || { echo "ensure-runtime: sha256 mismatch for \$url (expected \$want, got \$got)" >&2; exit 1; }

if [ "\${NANOSB_VERIFY_COSIGN:-0}" = "1" ] && command -v cosign >/dev/null 2>&1; then
  if curl -fsSL -o "\$tmp/\$asset.sig" "\$url.sig" 2>/dev/null; then
    cosign verify-blob \\
      --signature "\$tmp/\$asset.sig" \\
      --certificate-identity-regexp 'https://github.com/nanosandboxai/.*' \\
      --certificate-oidc-issuer https://token.actions.githubusercontent.com \\
      "\$tmp/\$asset" >&2
  fi
fi

# Unpacked beside its place and renamed into it, the helper last: a full disk or a
# kill in the middle leaves no half of a runtime that the next call takes for
# installed.
mkdir -p "\$home"
find "\$home" -maxdepth 1 -name '.ensure-runtime.??????' -mmin +60 -exec rm -rf {} + 2>/dev/null || true
stage="\$(mktemp -d "\$home/.ensure-runtime.XXXXXX")"
trap 'rm -rf "\$tmp" "\$stage"' EXIT
tar xzf "\$tmp/\$asset" -C "\$stage"
[ -f "\$stage/bin/nanosb-runtime" ] || { echo "ensure-runtime: install failed (no bin/nanosb-runtime in \$asset)" >&2; exit 1; }
chmod +x "\$stage/bin/nanosb-runtime"
[ -f "\$stage/bin/gvproxy" ] && chmod +x "\$stage/bin/gvproxy" || true
[ -f "\$stage/guest-bin/exec-agent" ] && chmod +x "\$stage/guest-bin/exec-agent" || true

if [ "\$os" = darwin ] && command -v codesign >/dev/null 2>&1; then
  # Re-sign ad-hoc. macOS requires the com.apple.security.hypervisor entitlement
  # for Hypervisor.framework; pass it when the bundle (or repo) ships a plist so
  # the re-sign does not strip it.
  ent="\$stage/entitlements.plist"
  [ -f "\$ent" ] || ent="\$(cd "\$(dirname "\$0")/.." && pwd)/../entitlements.plist"
  if [ -f "\$ent" ]; then
    codesign --force --sign - --entitlements "\$ent" "\$stage/bin/nanosb-runtime" 2>/dev/null || true
  else
    codesign --force --sign - "\$stage/bin/nanosb-runtime" 2>/dev/null || true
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
lock="\$home/.ensure-runtime.lock"
mine="\$lock/\$\$.\${stage##*.}"
holder=""
held_by_another() {
  local file
  for file in "\$lock"/*; do
    if [ "\$file" = "\$mine" ] || [ ! -e "\$file" ]; then continue; fi
    holder="\${file##*/}"
    holder="\${holder%%.*}"
    if kill -0 "\$holder" 2>/dev/null && [ -z "\$(find "\$file" -mmin +1 2>/dev/null)" ]; then return 0; fi
    rm -f "\$file"
  done
  return 1
}
trap 'rm -rf "\$tmp" "\$stage"; rm -f "\$mine"; rmdir "\$lock" 2>/dev/null || true' EXIT
tries=0
while :; do
  # The one that is waited for has done it.
  [ -x "\$bin" ] && exit 0
  if ! held_by_another; then
    if mkdir -p "\$lock" 2>/dev/null && { : > "\$mine"; } 2>/dev/null && ! held_by_another; then break; fi
    rm -f "\$mine"
  fi
  tries=\$((tries + 1))
  if [ "\$tries" -gt 900 ]; then
    echo "ensure-runtime: cannot take the lock \$lock (process \${holder:-unknown})" >&2
    exit 1
  fi
  # Not in step with another call that gave way at the same time.
  sleep "0.\$((RANDOM % 20 + 10))"
done
[ -x "\$bin" ] && exit 0

mkdir -p "\$home/bin" "\$home/libs" "\$home/guest-bin"
# A stale firmware marker (Docker netfilter, eBPF sensor) would keep a capability
# advertised for firmware without the overlay; the bundle carries the ones that
# apply. The replaced audit overlay's marker enables nothing: removed too.
stale=""
for marker in docker-netfilter activity-ebpf activity-audit; do
  [ -f "\$stage/libs/libkrunfw.\$marker" ] || stale="\$stale \$marker"
done
(cd "\$stage" && find . ! -type d ! -path ./bin/nanosb-runtime) | while IFS= read -r file; do
  mkdir -p "\$home/\$(dirname "\$file")"
  mv -f "\$stage/\$file" "\$home/\$file"
done
for marker in \$stale; do rm -f "\$home/libs/libkrunfw.\$marker"; done
mv -f "\$stage/bin/nanosb-runtime" "\$bin"

[ -x "\$bin" ] || { echo "ensure-runtime: install failed (\$bin not executable)" >&2; exit 1; }
echo "ensure-runtime: installed \$ver into \$home" >&2
exit 0
`;

// ---------------------------------------------------------------------------
// OS decisions (pure; `windows` and `env` are injectable for tests)
// ---------------------------------------------------------------------------

function isWindows(windows) {
  return windows ?? process.platform === "win32";
}

function pathFor(windows) {
  return isWindows(windows) ? win32 : posix;
}

/** File name of the helper: `nanosb-runtime.exe` on Windows. */
export function runtimeBinName(windows) {
  return isWindows(windows) ? "nanosb-runtime.exe" : "nanosb-runtime";
}

/**
 * `$NANOSB_HOME`, defaulting to `~/.nanosandbox` (on Windows
 * `%USERPROFILE%\.nanosandbox`).
 */
export function nanosbHome({ windows, env = process.env } = {}) {
  if (env.NANOSB_HOME) return env.NANOSB_HOME;
  if (isWindows(windows)) return win32.join(env.USERPROFILE || homedir(), ".nanosandbox");
  return posix.join(homedir(), ".nanosandbox");
}

function defaultIsExecutable(path, windows) {
  try {
    if (!statSync(path).isFile()) return false;
    if (!isWindows(windows)) accessSync(path, fsConstants.X_OK);
    return true;
  } catch {
    return false;
  }
}

/** First `name` in the directories of `PATH` (`;`-separated on Windows). */
export function findOnPath(name, { windows, env = process.env, isExecutable } = {}) {
  const check = isExecutable ?? ((p) => defaultIsExecutable(p, windows));
  const P = pathFor(windows);
  const raw = env.PATH ?? env.Path ?? "";
  for (let dir of raw.split(P.delimiter)) {
    if (isWindows(windows)) dir = dir.replace(/^"(.*)"$/, "$1");
    if (!dir) continue;
    const cand = P.join(dir, name);
    if (check(cand)) return cand;
  }
  return null;
}

/**
 * Locate the helper: `NANOSB_RUNTIME_BIN` → `$NANOSB_HOME/bin` → `PATH` →
 * the repo's `target/debug` (`nanosb-runtime.exe` on Windows).
 */
export function findRuntimeBin({
  windows,
  env = process.env,
  exists = existsSync,
  isExecutable,
  repoRoot = REPO_ROOT,
} = {}) {
  const P = pathFor(windows);
  const name = runtimeBinName(windows);
  const fromEnv = env.NANOSB_RUNTIME_BIN;
  if (fromEnv && exists(fromEnv)) return fromEnv;
  const bundled = P.join(nanosbHome({ windows, env }), "bin", name);
  if (exists(bundled)) return bundled;
  const onPath = findOnPath(name, { windows, env, isExecutable });
  if (onPath) return onPath;
  const dev = P.join(repoRoot, "target", "debug", name);
  if (exists(dev)) return dev;
  return null;
}

/** The provisioner's file name: `ensure-runtime.ps1` on Windows. */
export function provisionerFile(windows) {
  return isWindows(windows) ? "ensure-runtime.ps1" : "ensure-runtime.sh";
}

/** The provisioner script embedded in the SDK for this OS. */
export function embeddedProvisioner(windows) {
  return isWindows(windows) ? ENSURE_RUNTIME_PS1 : EMBEDDED_PROVISIONER;
}

/**
 * The provisioner script on disk: `NANOSB_PROVISIONER` → the repo's
 * `scripts/sdk/ensure-runtime.{sh,ps1}` → one next to this module; `null`
 * means "use the embedded copy".
 */
export function findProvisioner({ windows, env = process.env, exists = existsSync, from = __dirname } = {}) {
  const fromEnv = env.NANOSB_PROVISIONER;
  if (fromEnv && exists(fromEnv)) return fromEnv;
  const file = provisionerFile(windows);
  let base = from;
  for (let i = 0; i < 4; i++) {
    const cand = join(base, "scripts", "sdk", file);
    if (exists(cand)) return cand;
    base = dirname(base);
  }
  const side = join(from, file);
  if (exists(side)) return side;
  return null;
}

/**
 * The command that runs a provisioner script: `bash <script>`, or on Windows
 * `powershell.exe -NoProfile -NonInteractive -ExecutionPolicy Bypass -File <script>`.
 */
export function provisionerCommand(script, { windows, env = process.env } = {}) {
  if (isWindows(windows)) return powershellCommand(script, env);
  return ["bash", [script]];
}

/** `nanosb-runtime serve --socket <socket>` (on Windows the path names the named pipe). */
export function serveCommand(bin, socket) {
  return [bin, ["serve", "--socket", socket]];
}

// Environment for the provisioner child process: inherits the caller's
// environment and pins NANOSB_VERSION to the SDK's own version when the user
// has not provided one. A user-provided NANOSB_VERSION is never overridden.
export function provisionerEnv(env = process.env) {
  const out = { ...env };
  if (!out.NANOSB_VERSION) out.NANOSB_VERSION = sdkVersion();
  return out;
}

async function runProvisioner() {
  const env = provisionerEnv();
  const run = async (script) => {
    const [exe, args] = provisionerCommand(script, { env });
    await execFileAsync(exe, args, { env, windowsHide: true });
  };
  const script = findProvisioner();
  if (script) {
    await run(script);
    return;
  }
  const dir = await mkdtemp(join(tmpdir(), "nanosandbox-ensure-"));
  const path = join(dir, provisionerFile());
  try {
    await writeFile(path, embeddedProvisioner());
    await run(path);
  } finally {
    await rm(dir, { recursive: true, force: true, maxRetries: 5 });
  }
}

export async function ensureRuntime() {
  const found = findRuntimeBin();
  if (found) return found;
  await runProvisioner();
  return findRuntimeBin();
}

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

export class ManagedRuntime {
  constructor(proc, dir, socket) {
    this.proc = proc;
    this.dir = dir;
    this.socket = socket;
  }

  /**
   * Start `nanosb-runtime serve --socket <private temp dir>/helper.sock`
   * (provisioning the runtime first if needed) and wait for its endpoint
   * file. `bin` overrides the helper binary.
   */
  static async start(waitMs = 15000, { bin } = {}) {
    bin = bin ?? (await ensureRuntime());
    if (!bin) {
      throw new Error(
        `${runtimeBinName()} not found and could not be provisioned; set ` +
          "NANOSB_RUNTIME_BIN, or NANOSB_VERSION to allow auto-download",
      );
    }
    const dir = await mkdtemp(join(tmpdir(), "nanosb-e2e-"));
    const socket = join(dir, "helper.sock");
    const [exe, args] = serveCommand(bin, socket);
    const proc = spawn(exe, args, { stdio: "ignore", windowsHide: true });
    let spawnError = null;
    proc.once("error", (err) => {
      spawnError = err;
    });
    const deadline = Date.now() + waitMs;
    while (!existsSync(socket)) {
      if (spawnError || proc.exitCode !== null) {
        await rm(dir, { recursive: true, force: true, maxRetries: 5 });
        throw new Error(
          `nanosb-runtime exited before opening its socket${spawnError ? `: ${spawnError.message}` : ""}`,
        );
      }
      if (Date.now() > deadline) {
        await stopProcess(proc);
        await rm(dir, { recursive: true, force: true, maxRetries: 5 });
        throw new Error("timed out waiting for the helper socket");
      }
      await sleep(50);
    }
    return new ManagedRuntime(proc, dir, socket);
  }

  async close() {
    await stopProcess(this.proc);
    // On Windows the dying process can hold files briefly: retry.
    await rm(this.dir, { recursive: true, force: true, maxRetries: 5 });
  }
}

// SIGTERM, then SIGKILL after 5 s (on Windows both terminate the process).
async function stopProcess(proc) {
  if (!proc || proc.exitCode !== null || proc.signalCode !== null) return;
  await new Promise((resolve) => {
    const t = setTimeout(() => {
      try {
        proc.kill("SIGKILL");
      } catch {}
      resolve();
    }, 5000);
    proc.once("exit", () => {
      clearTimeout(t);
      resolve();
    });
    try {
      proc.kill("SIGTERM");
    } catch {}
  });
}
