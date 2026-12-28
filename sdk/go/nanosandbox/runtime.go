package nanosandbox

import (
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"strings"
	"time"
)

// sdkVersion is the SDK's own release version, used to pin the runtime version
// when the user has not set NANOSB_VERSION, so `go get
// github.com/nanosandboxai/nanosandbox/sdk/go@v0.4.0` provisions the matching
// runtime v0.4.0.
const sdkVersion = "0.4.0"

// embeddedProvisioner is the shared ensure-runtime.sh provisioner, shipped with
// the SDK so auto-provisioning works from an installed package with no repo
// present. Kept in sync with scripts/sdk/ensure-runtime.sh (checked by
// TestEmbeddedProvisionersMatchScripts).
const embeddedProvisioner = `#!/usr/bin/env bash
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
`

// runtimeHost holds the OS decisions of ManagedRuntime: where the helper and
// the provisioner live and how the provisioner runs. Every input is injected so
// the Windows branch is unit-testable on any OS (and vice versa).
type runtimeHost struct {
	goos     string
	getenv   func(string) string
	homeDir  func() (string, error)
	isFile   func(string) bool
	lookPath func(string) (string, error)
	getwd    func() (string, error)
}

// hostRuntime returns the decisions for the running OS.
func hostRuntime() runtimeHost {
	return runtimeHost{
		goos:    runtime.GOOS,
		getenv:  os.Getenv,
		homeDir: os.UserHomeDir,
		isFile: func(p string) bool {
			st, err := os.Stat(p)
			return err == nil && !st.IsDir()
		},
		lookPath: exec.LookPath,
		getwd:    os.Getwd,
	}
}

func (h runtimeHost) windows() bool { return h.goos == "windows" }

func (h runtimeHost) sep() string {
	if h.windows() {
		return `\`
	}
	return "/"
}

// join joins path elements with the target OS's separator (filepath.Join
// when the target is the running OS).
func (h runtimeHost) join(elem ...string) string {
	if h.goos == runtime.GOOS {
		return filepath.Join(elem...)
	}
	sep := h.sep()
	out := ""
	for _, e := range elem {
		if e == "" {
			continue
		}
		if out == "" {
			out = e
			continue
		}
		out = strings.TrimRight(out, `/\`) + sep + strings.TrimLeft(e, `/\`)
	}
	return out
}

// parent returns the parent directory (itself at a root).
func (h runtimeHost) parent(p string) string {
	if h.goos == runtime.GOOS {
		return filepath.Dir(p)
	}
	trimmed := strings.TrimRight(p, `/\`)
	idx := strings.LastIndexAny(trimmed, `/\`)
	if idx < 0 {
		return p
	}
	if idx == 0 {
		return trimmed[:1]
	}
	dir := trimmed[:idx]
	if h.windows() && len(dir) == 2 && dir[1] == ':' {
		return dir + `\`
	}
	return dir
}

// runtimeExe is the helper's file name.
func (h runtimeHost) runtimeExe() string {
	if h.windows() {
		return "nanosb-runtime.exe"
	}
	return "nanosb-runtime"
}

// nanosbHome is $NANOSB_HOME, defaulting to ~/.nanosandbox
// (%USERPROFILE%\.nanosandbox on Windows).
func (h runtimeHost) nanosbHome() string {
	if home := h.getenv("NANOSB_HOME"); home != "" {
		return home
	}
	if h.windows() {
		if profile := h.getenv("USERPROFILE"); profile != "" {
			return h.join(profile, ".nanosandbox")
		}
	}
	if dir, err := h.homeDir(); err == nil && dir != "" {
		return h.join(dir, ".nanosandbox")
	}
	return ""
}

// findUp walks up from the working directory looking for rel (at most 8
// levels).
func (h runtimeHost) findUp(rel ...string) string {
	dir, err := h.getwd()
	for i := 0; i < 8 && err == nil; i++ {
		cand := h.join(append([]string{dir}, rel...)...)
		if h.isFile(cand) {
			return cand
		}
		parent := h.parent(dir)
		if parent == dir {
			break
		}
		dir = parent
	}
	return ""
}

// findRuntimeBin: NANOSB_RUNTIME_BIN -> $NANOSB_HOME/bin -> PATH -> the repo
// target/debug build.
func (h runtimeHost) findRuntimeBin() string {
	if p := h.getenv("NANOSB_RUNTIME_BIN"); p != "" && h.isFile(p) {
		return p
	}
	exe := h.runtimeExe()
	if home := h.nanosbHome(); home != "" {
		if cand := h.join(home, "bin", exe); h.isFile(cand) {
			return cand
		}
	}
	if p, err := h.lookPath(exe); err == nil && p != "" {
		return p
	}
	return h.findUp("target", "debug", exe)
}

// provisionerScript is the provisioner's file name.
func (h runtimeHost) provisionerScript() string {
	if h.windows() {
		return "ensure-runtime.ps1"
	}
	return "ensure-runtime.sh"
}

// embeddedProvisioner is the SDK's copy of the provisioner for this OS.
func (h runtimeHost) embeddedProvisioner() string {
	if h.windows() {
		return embeddedProvisionerPS1
	}
	return embeddedProvisioner
}

// findProvisioner: NANOSB_PROVISIONER -> the repo scripts/sdk provisioner;
// "" means the embedded copy.
func (h runtimeHost) findProvisioner() string {
	if p := h.getenv("NANOSB_PROVISIONER"); p != "" && h.isFile(p) {
		return p
	}
	return h.findUp("scripts", "sdk", h.provisionerScript())
}

// provisionerCommand is the program and arguments that run script: bash on
// macOS/Linux; on Windows the system Windows PowerShell
// (%SystemRoot%\System32\WindowsPowerShell\v1.0\powershell.exe) with
// -NoProfile -NonInteractive -ExecutionPolicy Bypass -File.
func (h runtimeHost) provisionerCommand(script string) (string, []string) {
	if h.windows() {
		root := h.getenv("SystemRoot")
		if root == "" {
			root = `C:\Windows`
		}
		ps := h.join(root, "System32", "WindowsPowerShell", "v1.0", "powershell.exe")
		return ps, []string{"-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-File", script}
	}
	return "bash", []string{script}
}

// FindRuntimeBin locates the nanosb-runtime helper (nanosb-runtime.exe on
// Windows), in order of preference: NANOSB_RUNTIME_BIN -> $NANOSB_HOME/bin
// (default ~/.nanosandbox, %USERPROFILE%\.nanosandbox on Windows) -> PATH ->
// the repo target/debug build. "" when not found.
func FindRuntimeBin() string {
	return hostRuntime().findRuntimeBin()
}

// ManagedRuntime is a running nanosb-runtime helper on a private endpoint.
type ManagedRuntime struct {
	cmd  *exec.Cmd
	done chan struct{}
	Dir  string
	// Socket is the endpoint path to pass to Connect (on Windows the path
	// whose named pipe the helper serves).
	Socket string
}

// provisionerEnv returns the environment for the provisioner child process: the
// caller's environment with NANOSB_VERSION pinned to the SDK's own version when
// the user has not provided one. A user-provided NANOSB_VERSION is never
// overridden.
func provisionerEnv() []string {
	return provisionerEnvFrom(os.Environ())
}

func provisionerEnvFrom(env []string) []string {
	for _, kv := range env {
		if strings.HasPrefix(kv, "NANOSB_VERSION=") && len(kv) > len("NANOSB_VERSION=") {
			return env
		}
	}
	return append(env, "NANOSB_VERSION="+sdkVersion)
}

// runProvisioner runs the provisioner (a located script or the embedded copy)
// to download+verify+install the runtime under $NANOSB_HOME.
func runProvisioner() error {
	h := hostRuntime()
	script := h.findProvisioner()
	if script == "" {
		pattern := "nanosandbox-ensure-*.sh"
		if h.windows() {
			pattern = "nanosandbox-ensure-*.ps1"
		}
		f, err := os.CreateTemp("", pattern)
		if err != nil {
			return err
		}
		path := f.Name()
		if _, werr := f.WriteString(h.embeddedProvisioner()); werr != nil {
			f.Close()
			os.Remove(path)
			return werr
		}
		if cerr := f.Close(); cerr != nil {
			os.Remove(path)
			return cerr
		}
		defer os.Remove(path)
		script = path
	}
	name, args := h.provisionerCommand(script)
	cmd := exec.Command(name, args...)
	cmd.Env = provisionerEnv()
	cmd.Stdout = os.Stderr
	cmd.Stderr = os.Stderr
	return cmd.Run()
}

// ensureRuntime returns the helper path, provisioning it (download+verify) if
// missing.
func ensureRuntime() (string, error) {
	if bin := FindRuntimeBin(); bin != "" {
		return bin, nil
	}
	if err := runProvisioner(); err != nil {
		return "", err
	}
	if bin := FindRuntimeBin(); bin != "" {
		return bin, nil
	}
	return "", fmt.Errorf("nanosb-runtime not found after provisioning")
}

// StartRuntime locates the helper (provisioning it if missing), serves it on
// an endpoint in a private temp directory (`serve --socket <dir>/helper.sock`),
// and waits for the endpoint to appear: the socket file, or on Windows the
// endpoint file the helper creates once its named pipe is listening.
func StartRuntime(wait time.Duration) (*ManagedRuntime, error) {
	bin, err := ensureRuntime()
	if err != nil {
		return nil, fmt.Errorf(
			"nanosb-runtime not found and could not be provisioned; set "+
				"NANOSB_RUNTIME_BIN, or NANOSB_VERSION to allow auto-download: %w",
			err,
		)
	}
	dir, err := os.MkdirTemp("", "nanosb-e2e-")
	if err != nil {
		return nil, err
	}
	socket := filepath.Join(dir, "helper.sock")
	cmd := exec.Command(bin, "serve", "--socket", socket)
	if err := cmd.Start(); err != nil {
		os.RemoveAll(dir)
		return nil, err
	}
	done := make(chan struct{})
	go func() {
		_ = cmd.Wait()
		close(done)
	}()
	rt := &ManagedRuntime{cmd: cmd, done: done, Dir: dir, Socket: socket}
	deadline := time.Now().Add(wait)
	for {
		if _, err := os.Stat(socket); err == nil {
			return rt, nil
		}
		select {
		case <-done:
			os.RemoveAll(dir)
			return nil, fmt.Errorf("nanosb-runtime exited before opening its endpoint (%s)", cmd.ProcessState)
		default:
		}
		if time.Now().After(deadline) {
			rt.Close()
			return nil, fmt.Errorf("timed out waiting for the helper endpoint %s", socket)
		}
		time.Sleep(50 * time.Millisecond)
	}
}

// Close kills the helper, waits for it to exit, and removes its temp
// directory.
func (r *ManagedRuntime) Close() {
	if r.cmd != nil && r.cmd.Process != nil {
		_ = r.cmd.Process.Kill()
		if r.done != nil {
			<-r.done
		} else {
			_ = r.cmd.Wait()
		}
	}
	if r.Dir != "" {
		_ = os.RemoveAll(r.Dir)
	}
}
