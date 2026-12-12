// Managed nanosandbox runtime: locate the helper, spawn it, and connect.
//
// Lets a TypeScript SDK user manage real sandboxes without starting the helper
// by hand. The helper (`nanosb-runtime serve`) owns the microVM lifecycle; SDK
// calls are protocol messages over its Unix socket.
//
//   const rt = await ManagedRuntime.start();
//   const client = await SandboxClient.connect(rt.socket);
//   const box = await client.create({ image: "library/alpine:latest", name: "demo" });
//   await rt.close();
//
// If the helper is not installed, `ManagedRuntime.start()` provisions it: it
// runs the shared `ensure-runtime.sh` provisioner, which downloads the
// per-platform runtime bundle (nanosb-runtime + libkrunfw + gvproxy +
// exec-agent) from the release, verifies it, and installs it under
// `$NANOSB_HOME`. This makes `npm install nanosandbox-sdk` the only step
// needed.
//
// Provisioning is configured by env. `NANOSB_VERSION` selects the runtime
// version to download; when the user has not set it, the SDK pins it to its own
// version (read from the package manifest), so `npm install
// nanosandbox-sdk@0.3.0` provisions runtime v0.3.0. Other knobs:
// `NANOSB_HOME`, `NANOSB_RUNTIME_URL`, `NANOSB_RUNTIME_SHA256`, and
// `NANOSB_OFFLINE=1` to never download.

import { spawn, execFile, execFileSync } from "node:child_process";
import { existsSync, readFileSync } from "node:fs";
import { mkdtemp, rm, writeFile } from "node:fs/promises";
import { homedir, tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { promisify } from "node:util";

const execFileAsync = promisify(execFile);
const __dirname = dirname(fileURLToPath(import.meta.url));

// Embedded provisioner — shipped with the SDK so auto-provisioning works from an
// installed package with no repo present. Kept in sync with
// scripts/sdk/ensure-runtime.sh.
const EMBEDDED_PROVISIONER = `#!/usr/bin/env bash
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
#   NANOSB_RUNTIME_SHA256    expected sha256 of the bundle (optional, verified)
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

echo "ensure-runtime: downloading \$url" >&2
curl -fsSL -o "\$tmp/\$asset" "\$url"

if [ -n "\${NANOSB_RUNTIME_SHA256:-}" ]; then
  got="\$(shasum -a 256 "\$tmp/\$asset" | awk '{print \$1}')"
  [ "\$got" = "\$NANOSB_RUNTIME_SHA256" ] || { echo "ensure-runtime: sha256 mismatch (got \$got)" >&2; exit 1; }
fi

if [ "\${NANOSB_VERIFY_COSIGN:-0}" = "1" ] && command -v cosign >/dev/null 2>&1; then
  if curl -fsSL -o "\$tmp/\$asset.sig" "\$url.sig" 2>/dev/null; then
    cosign verify-blob \\
      --signature "\$tmp/\$asset.sig" \\
      --certificate-identity-regexp 'https://github.com/nanosandboxai/.*' \\
      --certificate-oidc-issuer https://token.actions.githubusercontent.com \\
      "\$tmp/\$asset" >&2
  fi
fi

mkdir -p "\$home/bin" "\$home/libs" "\$home/guest-bin"
# A stale Docker-netfilter marker would keep bridge networking advertised for
# firmware without the overlay; the bundle carries a fresh one when it applies.
rm -f "\$home/libs/libkrunfw.docker-netfilter"
tar xzf "\$tmp/\$asset" -C "\$home"
chmod +x "\$home/bin/nanosb-runtime" 2>/dev/null || true
[ -f "\$home/bin/gvproxy" ] && chmod +x "\$home/bin/gvproxy" || true
[ -f "\$home/guest-bin/exec-agent" ] && chmod +x "\$home/guest-bin/exec-agent" || true

if [ "\$os" = darwin ] && command -v codesign >/dev/null 2>&1; then
  # Re-sign ad-hoc. macOS requires the com.apple.security.hypervisor entitlement
  # for Hypervisor.framework; pass it when the bundle (or repo) ships a plist so
  # the re-sign does not strip it.
  ent="\$home/entitlements.plist"
  [ -f "\$ent" ] || ent="\$(cd "\$(dirname "\$0")/.." && pwd)/../entitlements.plist"
  if [ -f "\$ent" ]; then
    codesign --force --sign - --entitlements "\$ent" "\$home/bin/nanosb-runtime" 2>/dev/null || true
  else
    codesign --force --sign - "\$home/bin/nanosb-runtime" 2>/dev/null || true
  fi
fi

[ -x "\$bin" ] || { echo "ensure-runtime: install failed (\$bin not executable)" >&2; exit 1; }
echo "ensure-runtime: installed \$ver into \$home" >&2
exit 0
`;

export function findRuntimeBin() {
  const env = process.env.NANOSB_RUNTIME_BIN;
  if (env && existsSync(env)) return env;
  const home = process.env.NANOSB_HOME || join(homedir(), ".nanosandbox");
  const bundled = join(home, "bin", "nanosb-runtime");
  if (existsSync(bundled)) return bundled;
  try {
    const which = execFileSync("which", ["nanosb-runtime"], { stdio: "ignore" })
      .toString()
      .trim();
    if (which) return which;
  } catch {
    // not on PATH
  }
  const repo = join(__dirname, "..", "..", "..");
  const dev = join(repo, "target", "debug", "nanosb-runtime");
  if (existsSync(dev)) return dev;
  return null;
}

function findProvisioner() {
  const env = process.env.NANOSB_PROVISIONER;
  if (env && existsSync(env)) return env;
  let base = __dirname;
  for (let i = 0; i < 4; i++) {
    const cand = join(base, "scripts", "sdk", "ensure-runtime.sh");
    if (existsSync(cand)) return cand;
    base = dirname(base);
  }
  const side = join(__dirname, "ensure-runtime.sh");
  if (existsSync(side)) return side;
  return null;
}

// The SDK's own release version, read from the package manifest. Used to pin
// the runtime version when the user has not set NANOSB_VERSION, so `npm
// install nanosandbox-sdk@0.3.0` provisions the matching runtime v0.3.0.
function sdkVersion() {
  try {
    const pkg = JSON.parse(readFileSync(join(__dirname, "..", "package.json"), "utf8"));
    if (pkg && typeof pkg.version === "string" && pkg.version) return pkg.version;
  } catch {
    // not installed / manifest unreadable
  }
  return "0.3.0";
}

// Environment for the provisioner child process: inherits the caller's
// environment and pins NANOSB_VERSION to the SDK's own version when the user
// has not provided one. A user-provided NANOSB_VERSION is never overridden.
function provisionerEnv() {
  const env = { ...process.env };
  if (!env.NANOSB_VERSION) env.NANOSB_VERSION = sdkVersion();
  return env;
}

async function runProvisioner() {
  const script = findProvisioner();
  if (script) {
    await execFileAsync("bash", [script], { stdio: "inherit", env: provisionerEnv() });
    return;
  }
  const dir = await mkdtemp(join(tmpdir(), "nanosandbox-ensure-"));
  const path = join(dir, "ensure-runtime.sh");
  try {
    await writeFile(path, EMBEDDED_PROVISIONER);
    await execFileAsync("bash", [path], { stdio: "inherit", env: provisionerEnv() });
  } finally {
    await rm(dir, { recursive: true, force: true });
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

  static async start(waitMs = 15000) {
    const bin = await ensureRuntime();
    if (!bin) {
      throw new Error(
        "nanosb-runtime not found and could not be provisioned; set " +
          "NANOSB_RUNTIME_BIN, or NANOSB_VERSION to allow auto-download",
      );
    }
    const dir = await mkdtemp(join(tmpdir(), "nanosb-e2e-"));
    const socket = join(dir, "helper.sock");
    const proc = spawn(bin, ["serve", "--socket", socket], { stdio: "ignore" });
    const deadline = Date.now() + waitMs;
    while (!existsSync(socket)) {
      if (proc.exitCode !== null) {
        await rm(dir, { recursive: true, force: true });
        throw new Error("nanosb-runtime exited before opening its socket");
      }
      if (Date.now() > deadline) {
        proc.kill();
        await rm(dir, { recursive: true, force: true });
        throw new Error("timed out waiting for the helper socket");
      }
      await sleep(50);
    }
    return new ManagedRuntime(proc, dir, socket);
  }

  async close() {
    if (this.proc && this.proc.exitCode === null) {
      this.proc.kill("SIGTERM");
      await new Promise((resolve) => {
        const t = setTimeout(() => {
          try {
            this.proc.kill("SIGKILL");
          } catch {}
          resolve();
        }, 5000);
        this.proc.once("exit", () => {
          clearTimeout(t);
          resolve();
        });
      });
    }
    await rm(this.dir, { recursive: true, force: true });
  }
}