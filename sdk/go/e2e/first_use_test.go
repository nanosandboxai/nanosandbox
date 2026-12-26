package e2e

import (
	"os"
	"path/filepath"
	"reflect"
	"runtime"
	"strings"
	"testing"
	"time"

	"github.com/nanosandboxai/nanosandbox/sdk/go/nanosandbox"
)

// unset removes a variable until the test has ended.
func unset(t *testing.T, name string) {
	t.Setenv(name, "") // it restores the value
	if err := os.Unsetenv(name); err != nil {
		t.Fatal(err)
	}
}

// TestLiveFirstUse is the first use of the SDK on a computer without the
// runtime: from an empty NANOSB_HOME, StartRuntime downloads the bundle, checks
// it, installs it and starts it, and one command runs in a sandbox.
//
// NANOSB_LIVE_BUNDLE_URL is a web server with
// `v<version>/nanosandbox-runtime-<os>-<arch>.*` and its `.sha256`, as in a
// release; scripts/sdk/live.py builds the bundle and serves it.
func TestLiveFirstUse(t *testing.T) {
	live(t)
	url, testImage := os.Getenv("NANOSB_LIVE_BUNDLE_URL"), image()
	if url == "" {
		t.Fatal("NANOSB_LIVE_BUNDLE_URL is not set (scripts/sdk/live.py sets it)")
	}
	// Short: the sockets of a sandbox are below it.
	home, err := os.MkdirTemp("", "nsb-")
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = os.RemoveAll(home) })
	for _, entry := range os.Environ() {
		if name, _, _ := strings.Cut(entry, "="); strings.HasPrefix(name, "NANOSB_") {
			unset(t, name)
		}
	}
	t.Setenv("NANOSB_HOME", home)
	t.Setenv("NANOSB_RUNTIME_URL", url)
	if found := nanosandbox.FindRuntimeBin(); found != "" {
		t.Fatalf("%s would be used, and nothing installed", found)
	}

	installed := filepath.Join(home, "bin", "nanosb-runtime")
	if runtime.GOOS == "windows" {
		installed += ".exe"
	}
	t.Setenv("NANOSB_RUNTIME_SHA256", strings.Repeat("0", 64))
	if rt, err := nanosandbox.StartRuntime(15 * time.Second); err == nil {
		rt.Close()
		t.Fatal("a bundle with the wrong sha256 was accepted")
	}
	if _, err := os.Stat(installed); err == nil {
		t.Fatal("a bundle with the wrong sha256 was installed")
	}
	unset(t, "NANOSB_RUNTIME_SHA256")

	var rt *nanosandbox.ManagedRuntime
	err = limited("install and start", 120*time.Second, func() (err error) {
		rt, err = nanosandbox.StartRuntime(15 * time.Second)
		return err
	})
	if err != nil {
		t.Fatal(err)
	}
	defer rt.Close()
	defer func() {
		if _, err := cleanUp(rt.Socket, "one"); err != nil {
			t.Errorf("clean up: %v", err)
		}
	}()
	if found := nanosandbox.FindRuntimeBin(); found != installed {
		t.Fatalf("the runtime is %q, not %q", found, installed)
	}
	var got any
	err = limited("create and exec", createLimit, func() error {
		client, err := nanosandbox.Connect(rt.Socket)
		if err != nil {
			return err
		}
		box, err := client.Create(toValue(object{
			"image": testImage, "name": "one", "cpus": 1, "memory_mb": 256, "detached": true,
		}))
		if err != nil {
			return err
		}
		res, err := box.Exec("echo", []string{"first"})
		got, err = resultOf(res, err, step{})
		return err
	})
	if want := (object{"exit_code": 0.0, "stdout": "first\n", "stderr": ""}); err != nil || !reflect.DeepEqual(got, want) {
		t.Fatalf("got %v (%v)%s", got, err, boxLogs("one"))
	}
}
