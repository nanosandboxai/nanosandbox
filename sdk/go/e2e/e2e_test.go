// Real end-to-end tests: a real helper and real microVMs.
//
// Opt-in: without NANOSB_E2E=1 they stay out of the unit run. With it, a
// missing helper or image is a failure, never a skip. NANOSB_TEST_IMAGE sets
// the image.
package e2e

import (
	"fmt"
	"os"
	"strings"
	"testing"
	"time"

	"github.com/nanosandboxai/nanosandbox/sdk/go/nanosandbox"
)

func names(list []nanosandbox.JsonValue) []string {
	out := make([]string, 0, len(list))
	for _, v := range list {
		if n, ok := v.Str("name"); ok {
			out = append(out, n)
		}
	}
	return out
}

func contains(hay []string, needle string) bool {
	for _, h := range hay {
		if h == needle {
			return true
		}
	}
	return false
}

// TestLiveMicroVMSmoke calls most verbs once, through StartRuntime. The exact
// checks are in the live corpus (live_test.go).
//
//	NANOSB_E2E=1 go test ./sdk/go/e2e -count=1 -run TestLiveMicroVMSmoke -v
func TestLiveMicroVMSmoke(t *testing.T) {
	live(t)
	if _, err := helperBin(); err != nil {
		t.Fatal(err)
	}
	name := fmt.Sprintf("gosmoke%d", os.Getpid())
	t.Cleanup(func() {
		if t.Failed() {
			t.Log(boxLogs(name))
		}
		if _, err := cleanUp(startHelper(t).socket, name); err != nil {
			t.Errorf("clean up: %v", err)
		}
	})
	rt, err := nanosandbox.StartRuntime(15 * time.Second)
	if err != nil {
		t.Fatal(err)
	}
	defer rt.Close()
	// Without the helper every call that waits fails.
	tooLong := time.AfterFunc(180*time.Second, func() {
		t.Error("no end after 180 s")
		rt.Close()
	})
	defer tooLong.Stop()

	client, err := nanosandbox.Connect(rt.Socket)
	if err != nil {
		t.Fatal(err)
	}
	if len(client.Capabilities()) == 0 {
		t.Fatal("no capabilities advertised")
	}

	spec := nanosandbox.NewSandboxBuilder(image()).WithName(name).WithResources(1, 256).Build()
	box, err := client.Create(spec)
	if err != nil {
		t.Fatal(err)
	}

	if st, _ := box.State(); st != "running" {
		t.Fatalf("expected running, got %q", st)
	}
	info, err := client.Get(name)
	if err != nil {
		t.Fatal(err)
	}
	if n, _ := info.Str("name"); n != name {
		t.Fatalf("get name %q", n)
	}

	out, err := box.Exec("echo", []string{"hello-from-live"})
	if err != nil {
		t.Fatal(err)
	}
	if code, _ := out.Int("exit_code"); code != 0 {
		t.Fatalf("exec exit %d", code)
	}
	if so, _ := out.Str("stdout"); so != "hello-from-live\n" {
		t.Fatalf("stdout %q", so)
	}

	if err := box.FsWrite("/tmp/live-conformance", []byte("written-by-live"), false); err != nil {
		t.Fatal(err)
	}
	if s, _ := box.FsReadToString("/tmp/live-conformance"); s != "written-by-live" {
		t.Fatalf("fs_read_to_string %q", s)
	}
	if ex, _ := box.FsExists("/tmp/live-conformance"); !ex {
		t.Fatal("fs_exists false")
	}
	if err := box.FsMkdir("/tmp/live-conformance-dir", true); err != nil {
		t.Fatal(err)
	}
	stat, _ := box.FsStat("/tmp/live-conformance-dir")
	inner := stat
	if nested, ok := stat.Get("stat"); ok {
		inner = nested
	}
	if isDir, _ := inner.Bool("is_dir"); !isDir {
		t.Fatal("fs_stat is_dir false")
	}

	if lines, err := box.Logs(10); err != nil || len(lines) == 0 {
		t.Fatalf("logs: %v %v", lines, err)
	}
	if m, err := box.Metrics(); err != nil {
		t.Fatal(err)
	} else if disk, _ := m.Int("disk_used_bytes"); disk <= 0 {
		t.Fatal("metrics disk_used_bytes <= 0")
	}
	if list, err := client.List(true); err != nil || !contains(names(list), name) {
		t.Fatalf("list: %v %v", list, err)
	}

	var streamOut string
	streamReq := nanosandbox.JsonObjectValue()
	streamReq.Set("command", nanosandbox.JsonStringValue("echo"))
	streamArgs := nanosandbox.JsonArrayValue()
	streamArgs.Append(nanosandbox.JsonStringValue("hello-stream"))
	streamReq.Set("args", streamArgs)
	code, err := box.ExecStream(streamReq, func(ev nanosandbox.JsonValue) {
		if e, _ := ev.Str("event"); e == "stdout" {
			d, _ := ev.Str("data")
			streamOut += d
		}
	})
	if err != nil {
		t.Fatal(err)
	}
	if code != 0 {
		t.Fatalf("exec_stream code %d", code)
	}
	if strings.TrimSpace(streamOut) != "hello-stream" {
		t.Fatalf("stream out %q", streamOut)
	}

	sh, err := box.Shell("echo hello-shell")
	if err != nil {
		t.Fatal(err)
	}
	if c, _ := sh.Int("exit_code"); c != 0 {
		t.Fatal("shell exit")
	}
	if so, _ := sh.Str("stdout"); strings.TrimSpace(so) != "hello-shell" {
		t.Fatalf("shell out %q", so)
	}

	sess, err := box.AttachSession()
	if err != nil {
		t.Fatal(err)
	}
	sess.Close()

	if err := box.SecretSet("LIVE_TOKEN", "s3cr3t"); err != nil {
		t.Fatal(err)
	}
	secrets, _ := box.SecretList()
	found := false
	for _, s := range secrets {
		if k, _ := s.Str("key"); k == "LIVE_TOKEN" {
			found = true
		}
		if v, ok := s.Get("value"); ok && !v.IsNull() {
			if vs := v.AsString(); vs != "" {
				t.Fatalf("secret value must be redacted, got %q", vs)
			}
		}
	}
	if !found {
		t.Fatal("LIVE_TOKEN not listed")
	}
	if err := box.SecretRemove("LIVE_TOKEN"); err != nil {
		t.Fatal(err)
	}

	if err := box.Pause(); err != nil {
		t.Fatal(err)
	}
	if st, _ := box.State(); st != "running" {
		t.Fatalf("state after pause %q", st)
	}
	if err := box.Resume(); err != nil {
		t.Fatal(err)
	}
	after, _ := box.Exec("echo", []string{"after-resume"})
	if so, _ := after.Str("stdout"); so != "after-resume\n" {
		t.Fatal("exec after resume failed")
	}

	vol := name + "-vol"
	if _, err := box.VolumeCreate(vol, rt.Dir+"/vol-data"); err != nil {
		t.Fatal(err)
	}
	if vols, _ := box.VolumeList(); !contains(names(vols), vol) {
		t.Fatal("volume not listed")
	}
	if err := box.VolumeRemove(vol); err != nil {
		t.Fatal(err)
	}

	snap, err := box.SnapshotCreate("")
	if err != nil {
		t.Fatal(err)
	}
	snapID, _ := snap.Str("id")
	if err := box.SnapshotRestore(snapID, name+"-restored"); err != nil {
		t.Fatal(err)
	}
	if err := box.SnapshotRemove(snapID); err != nil {
		t.Fatal(err)
	}
	if err := client.Sandbox(name + "-restored").Remove(true); err != nil {
		t.Fatal(err)
	}

	if err := box.Stop(true); err != nil {
		t.Fatal(err)
	}
	if err := client.Sandbox(name).Remove(true); err != nil {
		t.Fatal(err)
	}
	if list, _ := client.List(true); contains(names(list), name) {
		t.Fatal("sandbox still listed after remove")
	}
}
