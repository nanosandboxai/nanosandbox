package nanosandbox

import (
	"errors"
	"os"
	"path/filepath"
	"reflect"
	"strings"
	"testing"
)

// fakeHost is a runtimeHost over an in-memory environment and file set.
func fakeHost(goos string, env map[string]string, files []string, path map[string]string, cwd string) runtimeHost {
	set := map[string]bool{}
	for _, f := range files {
		set[f] = true
	}
	return runtimeHost{
		goos:   goos,
		getenv: func(k string) string { return env[k] },
		homeDir: func() (string, error) {
			if h, ok := env["HOME"]; ok {
				return h, nil
			}
			return "", errors.New("no home")
		},
		isFile: func(p string) bool { return set[p] },
		lookPath: func(name string) (string, error) {
			if p, ok := path[name]; ok {
				return p, nil
			}
			return "", errors.New("not on PATH")
		},
		getwd: func() (string, error) { return cwd, nil },
	}
}

func TestWindowsRuntimeLookupOrder(t *testing.T) {
	const profile = `C:\Users\alice`
	const repoBin = `C:\src\nanosandbox\target\debug\nanosb-runtime.exe`
	const homeBin = `C:\Users\alice\.nanosandbox\bin\nanosb-runtime.exe`
	const customHomeBin = `D:\nh\bin\nanosb-runtime.exe`
	const envBin = `E:\tools\nanosb-runtime.exe`
	const pathBin = `C:\bin\nanosb-runtime.exe`
	cwd := `C:\src\nanosandbox\sdk\go\tests`
	all := []string{repoBin, homeBin, customHomeBin, envBin}
	onPath := map[string]string{"nanosb-runtime.exe": pathBin}

	h := fakeHost("windows", map[string]string{"USERPROFILE": profile, "NANOSB_RUNTIME_BIN": envBin, "NANOSB_HOME": `D:\nh`}, all, onPath, cwd)
	if got := h.findRuntimeBin(); got != envBin {
		t.Fatalf("NANOSB_RUNTIME_BIN: %q", got)
	}
	h = fakeHost("windows", map[string]string{"USERPROFILE": profile, "NANOSB_RUNTIME_BIN": `E:\missing.exe`, "NANOSB_HOME": `D:\nh`}, all, onPath, cwd)
	if got := h.findRuntimeBin(); got != customHomeBin {
		t.Fatalf("NANOSB_HOME: %q", got)
	}
	h = fakeHost("windows", map[string]string{"USERPROFILE": profile}, all, onPath, cwd)
	if got := h.findRuntimeBin(); got != homeBin {
		t.Fatalf("default home: %q", got)
	}
	h = fakeHost("windows", map[string]string{"USERPROFILE": profile}, []string{repoBin}, onPath, cwd)
	if got := h.findRuntimeBin(); got != pathBin {
		t.Fatalf("PATH: %q", got)
	}
	h = fakeHost("windows", map[string]string{"USERPROFILE": profile}, []string{repoBin}, nil, cwd)
	if got := h.findRuntimeBin(); got != repoBin {
		t.Fatalf("repo target\\debug: %q", got)
	}
	h = fakeHost("windows", map[string]string{"USERPROFILE": profile}, nil, nil, cwd)
	if got := h.findRuntimeBin(); got != "" {
		t.Fatalf("nothing: %q", got)
	}
}

func TestWindowsNanosbHome(t *testing.T) {
	h := fakeHost("windows", map[string]string{"USERPROFILE": `C:\Users\bob`, "HOME": `/ignored`}, nil, nil, `C:\`)
	if got := h.nanosbHome(); got != `C:\Users\bob\.nanosandbox` {
		t.Fatalf("home: %q", got)
	}
	h = fakeHost("windows", map[string]string{"NANOSB_HOME": `D:\x`, "USERPROFILE": `C:\Users\bob`}, nil, nil, `C:\`)
	if got := h.nanosbHome(); got != `D:\x` {
		t.Fatalf("NANOSB_HOME: %q", got)
	}
}

func TestWindowsProvisioner(t *testing.T) {
	script := `C:\src\nanosandbox\scripts\sdk\ensure-runtime.ps1`
	h := fakeHost("windows", map[string]string{"SystemRoot": `C:\WINDOWS`}, []string{script}, nil, `C:\src\nanosandbox\sdk\go`)
	if got := h.findProvisioner(); got != script {
		t.Fatalf("repo provisioner: %q", got)
	}
	h = fakeHost("windows", map[string]string{"NANOSB_PROVISIONER": `D:\p.ps1`, "SystemRoot": `C:\WINDOWS`}, []string{script, `D:\p.ps1`}, nil, `C:\src\nanosandbox\sdk\go`)
	if got := h.findProvisioner(); got != `D:\p.ps1` {
		t.Fatalf("NANOSB_PROVISIONER: %q", got)
	}
	h = fakeHost("windows", map[string]string{"SystemRoot": `C:\WINDOWS`}, nil, nil, `C:\elsewhere`)
	if got := h.findProvisioner(); got != "" {
		t.Fatalf("want embedded, got %q", got)
	}
	if h.embeddedProvisioner() != embeddedProvisionerPS1 {
		t.Fatal("windows must embed ensure-runtime.ps1")
	}
	name, args := h.provisionerCommand(script)
	if name != `C:\WINDOWS\System32\WindowsPowerShell\v1.0\powershell.exe` {
		t.Fatalf("powershell: %q", name)
	}
	want := []string{"-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-File", script}
	if !reflect.DeepEqual(args, want) {
		t.Fatalf("args: %q", args)
	}
	h = fakeHost("windows", nil, nil, nil, `C:\`)
	if name, _ := h.provisionerCommand(script); name != `C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe` {
		t.Fatalf("default SystemRoot: %q", name)
	}
}

func TestPosixRuntimeDecisions(t *testing.T) {
	repoBin := "/src/nanosandbox/target/debug/nanosb-runtime"
	h := fakeHost("linux", map[string]string{"HOME": "/home/a"}, []string{repoBin, "/src/nanosandbox/scripts/sdk/ensure-runtime.sh"}, nil, "/src/nanosandbox/sdk/go")
	if got := h.findRuntimeBin(); got != repoBin {
		t.Fatalf("repo: %q", got)
	}
	if got := h.nanosbHome(); got != "/home/a/.nanosandbox" {
		t.Fatalf("home: %q", got)
	}
	if got := h.findProvisioner(); got != "/src/nanosandbox/scripts/sdk/ensure-runtime.sh" {
		t.Fatalf("provisioner: %q", got)
	}
	if name, args := h.provisionerCommand("/x.sh"); name != "bash" || !reflect.DeepEqual(args, []string{"/x.sh"}) {
		t.Fatalf("command: %q %q", name, args)
	}
	if h.embeddedProvisioner() != embeddedProvisioner {
		t.Fatal("posix must embed ensure-runtime.sh")
	}
}

func TestProvisionerEnvPinsVersion(t *testing.T) {
	got := provisionerEnvFrom([]string{"A=1"})
	if got[len(got)-1] != "NANOSB_VERSION="+sdkVersion {
		t.Fatalf("not pinned: %q", got)
	}
	got = provisionerEnvFrom([]string{"NANOSB_VERSION=9.9.9"})
	if len(got) != 1 {
		t.Fatalf("user version overridden: %q", got)
	}
	got = provisionerEnvFrom([]string{"NANOSB_VERSION="})
	if got[len(got)-1] != "NANOSB_VERSION="+sdkVersion {
		t.Fatalf("empty version not pinned: %q", got)
	}
}

func TestEmbeddedProvisionersMatchScripts(t *testing.T) {
	for file, embedded := range map[string]string{
		"ensure-runtime.sh":  embeddedProvisioner,
		"ensure-runtime.ps1": embeddedProvisionerPS1,
	} {
		data, err := os.ReadFile(filepath.Join("..", "..", "..", "scripts", "sdk", file))
		if err != nil {
			t.Fatalf("read %s: %v", file, err)
		}
		// A Windows checkout may carry CRLF line endings.
		want := strings.ReplaceAll(string(data), "\r\n", "\n")
		if embedded != want {
			t.Errorf("embedded %s is out of sync with scripts/sdk/%s", file, file)
		}
	}
}

func TestWindowsPipeNameExported(t *testing.T) {
	if got := WindowsPipeName(`C:\Users\alice\.nanosandbox\helper.sock`); got != `\\.\pipe\nanosb-535010f17aeef87b` {
		t.Fatalf("pipe: %q", got)
	}
}
