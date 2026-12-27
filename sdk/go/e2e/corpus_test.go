package e2e

// Runs the shared live corpus (sdk/conformance/live/*.json) through the Go SDK,
// against a real helper and real sandboxes. The format of a case and the
// meaning of its steps: sdk/conformance/README.md, "The live corpus".

import (
	"bytes"
	"crypto/rand"
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"reflect"
	"regexp"
	"slices"
	"strconv"
	"strings"
	"sync"
	"testing"
	"time"

	"github.com/nanosandboxai/nanosandbox/sdk/go/nanosandbox"
)

const (
	language    = "go"
	limit       = 60 * time.Second  // for a step
	createLimit = 180 * time.Second // the first one pulls the image
	conformance = "../../conformance"
)

type (
	object = map[string]any
	value  = nanosandbox.JsonValue
)

// live keeps a live test out of the unit run, and says so.
func live(t *testing.T) {
	t.Helper()
	if os.Getenv("NANOSB_E2E") != "1" {
		t.Skip("a live test: set NANOSB_E2E=1 to run it (docs/ci.md)")
	}
}

func image() string {
	if v := os.Getenv("NANOSB_TEST_IMAGE"); v != "" {
		return v
	}
	return "library/alpine:latest"
}

// helperBin is the helper to test. One that is asked for and missing is a
// failure, never a reason to take another one, to download one or to skip.
func helperBin() (string, error) {
	if asked := os.Getenv("NANOSB_RUNTIME_BIN"); asked != "" {
		if _, err := os.Stat(asked); err != nil {
			return "", fmt.Errorf("NANOSB_RUNTIME_BIN: there is no such helper: %w", err)
		}
	}
	if found := nanosandbox.FindRuntimeBin(); found != "" {
		return found, nil
	}
	return "", errors.New("no nanosb-runtime: set NANOSB_RUNTIME_BIN or NANOSB_HOME")
}

// limited is work's error, or one when it takes longer than the limit.
func limited(what string, within time.Duration, work func() error) error {
	done := make(chan error, 1)
	go func() { done <- work() }()
	select {
	case err := <-done:
		return err
	case <-time.After(within):
		return fmt.Errorf("no end after %s: %s", within, what)
	}
}

func tail(path string) string {
	data, err := os.ReadFile(path)
	if err != nil {
		return "(" + err.Error() + ")"
	}
	lines := strings.Split(strings.TrimSpace(string(data)), "\n")
	return strings.Join(lines[max(0, len(lines)-40):], "\n")
}

// boxLogs is what the runtime says about these sandboxes.
func boxLogs(names ...string) string {
	home := os.Getenv("NANOSB_HOME")
	if home == "" {
		user, _ := os.UserHomeDir()
		home = filepath.Join(user, ".nanosandbox")
	}
	out := ""
	for _, name := range names {
		for _, file := range []string{"state.json", "logs/supervisor.log"} {
			path := filepath.Join(home, "sandboxes", name, file)
			if _, err := os.Stat(path); err == nil {
				out += "\n--- " + name + "/" + file + "\n" + tail(path)
			}
		}
	}
	return out
}

// thisRun is part of every name the tests give: scripts/sdk/live.py removes
// what is left by it.
var thisRun = func() string {
	if run := os.Getenv("NANOSB_LIVE_RUN"); run != "" {
		return run
	}
	id := make([]byte, 4)
	_, _ = rand.Read(id)
	return "go" + hex.EncodeToString(id)
}()

// ofRun is whether a sandbox, volume or snapshot is of this run: exactly its id.
func ofRun(name, run string) bool {
	return name == run || strings.HasPrefix(name, run+"-")
}

// cleanUp removes every sandbox of run, and its snapshots and volumes. It
// returns the names of the sandboxes.
func cleanUp(socket, run string) ([]string, error) {
	names := make(chan []string, 1)
	err := limited("clean up", limit, func() error {
		found, err := removeAll(socket, run)
		names <- found
		return err
	})
	if err != nil {
		return nil, err
	}
	return <-names, nil
}

func removeAll(socket, run string) ([]string, error) {
	client, err := nanosandbox.Connect(socket)
	if err != nil {
		return nil, err
	}
	snapshots, err := client.Snapshots()
	if err != nil {
		return nil, err
	}
	for _, snapshot := range snapshots {
		id, _ := snapshot.Str("id")
		of, _ := snapshot.Str("sandbox")
		if ofRun(id, run) || ofRun(of, run) {
			if err := client.Sandbox(of).SnapshotRemove(id); err != nil {
				return nil, err
			}
		}
	}
	boxes, err := client.List(true)
	if err != nil {
		return nil, err
	}
	names := []string{}
	for _, info := range boxes {
		name, _ := info.Str("name")
		if !ofRun(name, run) {
			continue
		}
		names = append(names, name)
		box := client.Sandbox(name)
		// A running sandbox answers for the volumes.
		if volumes, err := box.VolumeList(); err == nil {
			for _, volume := range volumes {
				if id, _ := volume.Str("name"); ofRun(id, run) {
					_ = box.VolumeRemove(id)
				}
			}
		}
		if err := box.Remove(true); err != nil {
			return names, err
		}
	}
	return names, nil
}

// helper is one of our own whose output is kept, for the report of a failure
// (StartRuntime is tested by e2e_test.go and first_use_test.go).
type helper struct {
	cmd    *exec.Cmd
	ended  chan struct{}
	socket string
	log    string
}

func startHelper(t *testing.T) *helper {
	t.Helper()
	binary, err := helperBin()
	if err != nil {
		t.Fatal(err)
	}
	dir, err := os.MkdirTemp("", "nsb-"+thisRun+"-")
	if err != nil {
		t.Fatal(err)
	}
	h := &helper{
		ended:  make(chan struct{}),
		socket: filepath.Join(dir, "helper.sock"),
		log:    filepath.Join(dir, "helper.log"),
	}
	log, err := os.Create(h.log)
	if err != nil {
		t.Fatal(err)
	}
	defer log.Close()
	h.cmd = exec.Command(binary, "serve", "--socket", h.socket)
	h.cmd.Stdout, h.cmd.Stderr = log, log
	h.cmd.Env = append(os.Environ(), "NANOSB_HELPER_LOG=") // its log comes here
	if err := h.cmd.Start(); err != nil {
		t.Fatal(err)
	}
	go func() {
		_ = h.cmd.Wait()
		close(h.ended)
	}()
	t.Cleanup(func() {
		_ = h.cmd.Process.Kill()
		<-h.ended
		_ = os.RemoveAll(dir)
	})
	for deadline := time.Now().Add(30 * time.Second); ; {
		if _, err := os.Stat(h.socket); err == nil {
			return h
		}
		select {
		case <-h.ended:
			t.Fatalf("%s serves no socket; it said:\n%s", binary, tail(h.log))
		case <-time.After(50 * time.Millisecond):
		}
		if time.Now().After(deadline) {
			t.Fatalf("%s serves no socket after 30 s; it said:\n%s", binary, tail(h.log))
		}
	}
}

func dataOf(spec any) []byte {
	if text, ok := spec.(string); ok {
		return []byte(text)
	}
	data := spec.(object)
	if unit, ok := data["repeat"].(string); ok {
		return bytes.Repeat([]byte(unit), number(data["times"]))
	}
	out := make([]byte, number(data["random"]))
	x := uint32(number(data["seed"]))
	for i := range out {
		x = x*1664525 + 1013904223
		out[i] = byte(x >> 24)
	}
	return out
}

func number(v any) int {
	n, _ := v.(float64)
	return int(n)
}

func digest(data []byte) object {
	sum := sha256.Sum256(data)
	return object{"bytes": float64(len(data)), "sha256": hex.EncodeToString(sum[:])}
}

// plain is an answer of the SDK as encoding/json gives it.
func plain(v value) any {
	var out any
	if err := json.Unmarshal([]byte(nanosandbox.JsonStringify(v)), &out); err != nil {
		panic(err)
	}
	return out
}

func toValue(v any) value {
	text, err := json.Marshal(v)
	if err != nil {
		panic(err)
	}
	return nanosandbox.JsonParseOr(string(text))
}

// pick is an object with these fields of an answer.
func pick(v value, keys ...string) object {
	all, out := plain(v).(object), object{}
	for _, key := range keys {
		out[key] = all[key]
	}
	return out
}

func resultOf(v value, err error, s step) (any, error) {
	if err != nil {
		return nil, err
	}
	out := pick(v, "exit_code", "stdout", "stderr")
	if s["digest"] == true {
		for _, key := range []string{"stdout", "stderr"} {
			out[key] = digest([]byte(out[key].(string)))
		}
	}
	return out, nil
}

// step is one step of a case, with its variables filled in.
type step object

func (s step) str(key string) string { text, _ := s[key].(string); return text }
func (s step) num(key string) int    { return number(s[key]) }
func (s step) yes(key string) bool   { return s[key] == true }
func (s step) args() []string {
	out := []string{}
	for _, arg := range s["args"].([]any) {
		out = append(out, arg.(string))
	}
	return out
}

// output is what a step in the background has collected so far.
type output struct {
	mu   sync.Mutex
	text strings.Builder
}

func (o *output) add(text string) {
	if o == nil {
		return
	}
	o.mu.Lock()
	defer o.mu.Unlock()
	o.text.WriteString(text)
}

func (o *output) String() string {
	o.mu.Lock()
	defer o.mu.Unlock()
	return o.text.String()
}

// testCase is one run of one case.
type testCase struct {
	client  *nanosandbox.SandboxClient
	run     string
	vars    map[string]string
	names   []string
	tasks   map[string]chan error
	output  map[string]*output
	session *nanosandbox.AttachSession
	console string
}

func (c *testCase) all(steps []step) error {
	for i, s := range steps {
		if err := c.step(s); err != nil {
			text, _ := json.Marshal(s)
			return fmt.Errorf("step %d, %.600s:\n%w%s", i+1, text, err, boxLogs(c.names...))
		}
	}
	if c.session != nil {
		c.session.Close()
	}
	return nil
}

func (c *testCase) step(s step) error {
	within := limit
	if s.str("op") == "create" {
		within = createLimit
	}
	if s["limit"] != nil {
		within = time.Duration(s.num("limit")) * time.Second
	}
	if of := s.str("of"); s.str("op") == "join" {
		return limited(of, within, func() error { return <-c.tasks[of] })
	}
	if name := s.str("start"); name != "" {
		c.output[name] = &output{}
		c.tasks[name] = make(chan error, 1)
		vars, done := c.copyVars(), c.tasks[name]
		go func() { done <- c.check(s, vars) }()
		return nil
	}
	return limited(s.str("op"), within, func() error { return c.check(s, c.copyVars()) })
}

func (c *testCase) copyVars() map[string]string {
	vars := map[string]string{}
	for k, v := range c.vars {
		vars[k] = v
	}
	return vars
}

func (c *testCase) check(s step, vars map[string]string) error {
	for i := range max(1, s.num("times")) {
		vars["i"] = strconv.Itoa(i)
		now := step(filled(object(s), vars).(object))
		got, err := ops[now.str("op")](c, now)
		var refused *nanosandbox.NanosbError
		switch {
		case err != nil && errors.As(err, &refused) && refused.Code == now.str("error"):
		case err != nil:
			return err
		case now["error"] != nil:
			return fmt.Errorf("expected the error %s, got %.2000v", now["error"], got)
		case !reflect.DeepEqual(got, now["expect"]):
			return fmt.Errorf("expected %.2000q\ngot      %.2000q", now["expect"], got)
		}
	}
	return nil
}

var variable = regexp.MustCompile(`\$\{\w+\}`)

func filled(v any, vars map[string]string) any {
	switch v := v.(type) {
	case string:
		return variable.ReplaceAllStringFunc(v, func(name string) string {
			if text, ok := vars[name[2:len(name)-1]]; ok {
				return text
			}
			return name
		})
	case []any:
		out := make([]any, len(v))
		for i := range v {
			out[i] = filled(v[i], vars)
		}
		return out
	case object:
		out := object{}
		for key := range v {
			out[filled(key, vars).(string)] = filled(v[key], vars)
		}
		return out
	}
	return v
}

func (c *testCase) box(s step) *nanosandbox.Sandbox { return c.client.Sandbox(s.str("box")) }

// states has only the sandboxes of this run: other tests may use the same
// machine.
func (c *testCase) states(list []value, err error) (any, error) {
	out := object{}
	for _, info := range list {
		if name, _ := info.Str("name"); ofRun(name, c.run) {
			out[name], _ = info.Str("state")
		}
	}
	return out, err
}

func (c *testCase) ours(list []value, err error, key string) (any, error) {
	names := []string{}
	for _, item := range list {
		if name, _ := item.Str(key); ofRun(name, c.run) {
			names = append(names, name)
		}
	}
	slices.Sort(names)
	out := []any{}
	for _, name := range names {
		out = append(out, name)
	}
	return out, err
}

func (c *testCase) streamed(s step, call func(func(value)) (int, error)) (any, error) {
	got := map[string]string{"stdout": "", "stderr": ""}
	code, err := call(func(event value) {
		name, _ := event.Str("event")
		data, _ := event.Str("data")
		if _, ok := got[name]; ok {
			got[name] += data
			c.output[s.str("start")].add(data)
		}
	})
	return resultOf(toValue(object{"exit_code": code, "stdout": got["stdout"], "stderr": got["stderr"]}), err, s)
}

func logLines(lines []value, err error, s step) (any, error) {
	out, last := []any{}, int64(-1)
	for _, line := range lines {
		cursor, _ := line.Int("cursor")
		if cursor <= last {
			return nil, fmt.Errorf("cursors that do not rise: %d, %d", last, cursor)
		}
		last = cursor
		if data, _ := line.Str("data"); strings.HasPrefix(data, s.str("prefix")) {
			out = append(out, pick(line, "source", "data"))
		}
	}
	return out, err
}

type operation func(c *testCase, s step) (any, error)

// done is an operation that answers nothing.
func done(call func(c *testCase, s step) error) operation {
	return func(c *testCase, s step) (any, error) { return nil, call(c, s) }
}

// ops has every step this SDK can do. One that is not here must be `missing`
// for this language in live-methods.json.
var ops map[string]operation

func init() {
	ops = map[string]operation{
		"create": done(func(c *testCase, s step) error {
			if !slices.Contains(c.names, s.str("box")) {
				c.names = append(c.names, s.str("box"))
			}
			spec := object{"image": image(), "name": s["box"], "cpus": 1, "memory_mb": 256, "detached": true}
			if more, ok := s["spec"].(object); ok {
				for key, v := range more {
					spec[key] = v
				}
			}
			_, err := c.client.Create(toValue(spec))
			return err
		}),
		"state": func(c *testCase, s step) (any, error) { return c.box(s).State() },
		"get": func(c *testCase, s step) (any, error) {
			for deadline := time.Now().Add(limit - 5*time.Second); ; time.Sleep(50 * time.Millisecond) {
				info, err := c.client.Get(s.str("box"))
				if err != nil {
					return nil, err
				}
				out := pick(info, "name", "state", "labels")
				out["paused"], _ = info.Bool("paused")
				if s["until"] == nil || s["until"] == out["state"] || time.Now().After(deadline) {
					return out, nil
				}
			}
		},
		"list": func(c *testCase, _ step) (any, error) { return c.states(c.client.List(true)) },
		"list_label": func(c *testCase, s step) (any, error) {
			return c.states(c.client.ListWithLabel(s.str("label"), true))
		},
		"start":     done(func(c *testCase, s step) error { return c.box(s).Start() }),
		"stop":      done(func(c *testCase, s step) error { return c.box(s).Stop(s.yes("force")) }),
		"restart":   done(func(c *testCase, s step) error { return c.box(s).Restart() }),
		"pause":     done(func(c *testCase, s step) error { return c.box(s).Pause() }),
		"resume":    done(func(c *testCase, s step) error { return c.box(s).Resume() }),
		"kill_with": done(func(c *testCase, s step) error { return c.box(s).KillWith(s.num("signal")) }),
		"wait": func(c *testCase, s step) (any, error) {
			timeout := float64(s.num("timeout"))
			res, err := c.box(s).Wait(&timeout)
			return object{"exit_code": float64(res.ExitCode), "state": res.State}, err
		},
		"wait_until_stopped": done(func(c *testCase, s step) error {
			_, err := c.box(s).WaitUntilStopped(float64(s.num("timeout")))
			return err
		}),
		"remove": done(func(c *testCase, s step) error { return c.box(s).Remove(s.yes("force")) }),
		"exec": func(c *testCase, s step) (any, error) {
			res, err := c.box(s).Exec(s.str("command"), s.args())
			return resultOf(res, err, s)
		},
		"exec_with": func(c *testCase, s step) (any, error) {
			res, err := c.box(s).ExecWith(toValue(s["request"]))
			return resultOf(res, err, s)
		},
		"shell": func(c *testCase, s step) (any, error) {
			res, err := c.box(s).Shell(s.str("script"))
			return resultOf(res, err, s)
		},
		"exec_stream": func(c *testCase, s step) (any, error) {
			req := toValue(object{"command": s["command"], "args": s["args"]})
			return c.streamed(s, func(on func(value)) (int, error) { return c.box(s).ExecStream(req, on) })
		},
		"shell_stream": func(c *testCase, s step) (any, error) {
			return c.streamed(s, func(on func(value)) (int, error) {
				return c.box(s).ShellStream(s.str("script"), on)
			})
		},
		"seen": done(func(c *testCase, s step) error {
			out := c.output[s.str("of")]
			for deadline := time.Now().Add(limit - 5*time.Second); !strings.Contains(out.String(), s.str("text")); {
				if time.Now().After(deadline) {
					return fmt.Errorf("not seen; so far: %q", out)
				}
				time.Sleep(20 * time.Millisecond)
			}
			return nil
		}),
		"attach": done(func(c *testCase, s step) (err error) {
			c.session, err = c.box(s).AttachSession()
			return err
		}),
		"attach_input":  done(func(c *testCase, s step) error { return c.session.SendInput([]byte(s.str("data"))) }),
		"attach_resize": done(func(c *testCase, s step) error { return c.session.Resize(s.num("cols"), s.num("rows")) }),
		"attach_read": done(func(c *testCase, s step) error {
			for !strings.Contains(c.console, s.str("until")) {
				event, err := c.session.ReadEvents()
				if err != nil {
					return err
				}
				if event.IsNull() {
					return fmt.Errorf("the console ended: %q", c.console)
				}
				data, _ := event.Str("data")
				c.console += data
			}
			return nil
		}),
		"attach_end": done(func(c *testCase, _ step) error {
			for {
				if event, err := c.session.ReadEvents(); err != nil || event.IsNull() {
					return err
				}
			}
		}),
		"fs_read": func(c *testCase, s step) (any, error) {
			data, err := c.box(s).FsRead(s.str("path"))
			return digest(data), err
		},
		"fs_read_range": func(c *testCase, s step) (any, error) {
			data, err := c.box(s).FsReadRange(s.str("path"), s.num("offset"), s.num("length"))
			return digest(data), err
		},
		"fs_read_stream": func(c *testCase, s step) (any, error) {
			all, sizes := []byte{}, []any{}
			err := c.box(s).FsReadStream(s.str("path"), s.num("chunk"), func(chunk []byte) {
				all = append(all, chunk...)
				sizes = append(sizes, float64(len(chunk)))
			})
			out := digest(all)
			out["chunks"] = sizes
			return out, err
		},
		"fs_read_to_string": func(c *testCase, s step) (any, error) {
			text, err := c.box(s).FsReadToString(s.str("path"))
			if s.yes("digest") {
				return digest([]byte(text)), err
			}
			return text, err
		},
		"fs_write": done(func(c *testCase, s step) error {
			data, size := dataOf(s["data"]), s.num("pieces")
			if size == 0 {
				size = len(data)
			}
			for at := 0; at < len(data); at += size {
				piece := data[at:min(at+size, len(data))]
				if err := c.box(s).FsWrite(s.str("path"), piece, s.yes("append") || at > 0); err != nil {
					return err
				}
			}
			return nil
		}),
		"fs_write_stream": done(func(c *testCase, s step) error {
			return c.box(s).FsWriteStream(s.str("path"), dataOf(s["data"]), s.num("chunk"))
		}),
		"fs_list": func(c *testCase, s step) (any, error) {
			entries, err := c.box(s).FsList(s.str("path"))
			out := object{}
			for _, entry := range entries {
				e := plain(entry).(object)
				out[e["name"].(string)] = e["size"]
				if e["is_dir"] == true {
					out[e["name"].(string)] = "dir"
				}
			}
			return out, err
		},
		"fs_stat": func(c *testCase, s step) (any, error) {
			stat, err := c.box(s).FsStat(s.str("path"))
			if err != nil {
				return nil, err
			}
			return pick(stat, "is_dir", "size"), nil
		},
		"fs_exists": func(c *testCase, s step) (any, error) { return c.box(s).FsExists(s.str("path")) },
		"fs_mkdir":  done(func(c *testCase, s step) error { return c.box(s).FsMkdir(s.str("path"), s.yes("recursive")) }),
		"fs_remove": done(func(c *testCase, s step) error { return c.box(s).FsRemove(s.str("path")) }),
		"fs_remove_dir": done(func(c *testCase, s step) error {
			return c.box(s).FsRemoveDir(s.str("path"), s.yes("recursive"))
		}),
		"fs_copy":   done(func(c *testCase, s step) error { return c.box(s).FsCopy(s.str("from"), s.str("to")) }),
		"fs_rename": done(func(c *testCase, s step) error { return c.box(s).FsRename(s.str("from"), s.str("to")) }),
		"fs_copy_from_host": done(func(c *testCase, s step) error {
			return c.box(s).FsCopyFromHost(s.str("host_path"), s.str("path"))
		}),
		"fs_copy_to_host": done(func(c *testCase, s step) error {
			return c.box(s).FsCopyToHost(s.str("path"), s.str("host_path"))
		}),
		"host_read": func(_ *testCase, s step) (any, error) {
			data, err := os.ReadFile(s.str("path"))
			return string(data), err
		},
		"host_write": done(func(_ *testCase, s step) error {
			return os.WriteFile(s.str("path"), dataOf(s["data"]), 0o644)
		}),
		"logs": func(c *testCase, s step) (any, error) {
			lines, err := c.box(s).Logs(s.num("tail"))
			return logLines(lines, err, s)
		},
		"logs_with": func(c *testCase, s step) (any, error) {
			cursor := -1
			if s["after"] != nil {
				lines, err := c.box(s).LogsWith(0, -1, "")
				if err != nil {
					return nil, err
				}
				for _, line := range lines {
					if data, _ := line.Str("data"); data == s.str("after") {
						at, _ := line.Int("cursor")
						cursor = int(at) + 1
					}
				}
			}
			lines, err := c.box(s).LogsWith(0, cursor, s.str("source"))
			return logLines(lines, err, s)
		},
		"logs_follow": func(c *testCase, s step) (any, error) {
			got := []any{}
			err := c.box(s).LogsFollow(func(line value) {
				if data, _ := line.Str("data"); strings.HasPrefix(data, s.str("prefix")) {
					got = append(got, data)
					c.output[s.str("start")].add(data + "\n")
				}
			}, 0)
			return got, err
		},
		"metrics": func(c *testCase, s step) (any, error) {
			sample, err := c.box(s).Metrics()
			if err != nil {
				return nil, err
			}
			return pick(sample, "cpus", "memory_total_bytes"), nil
		},
		"volume_create": done(func(c *testCase, s step) error {
			volume, err := c.box(s).VolumeCreate(s.str("volume"), "")
			if name := s.str("save"); name != "" && err == nil {
				c.vars[name], _ = volume.Str("dir")
			}
			return err
		}),
		"volume_list": func(c *testCase, s step) (any, error) {
			list, err := c.box(s).VolumeList()
			return c.ours(list, err, "name")
		},
		"volume_get": func(c *testCase, s step) (any, error) {
			volume, err := c.box(s).VolumeGet(s.str("volume"))
			name, _ := volume.Str("name")
			return name, err
		},
		"volume_remove": done(func(c *testCase, s step) error { return c.box(s).VolumeRemove(s.str("volume")) }),
		"secret_set":    done(func(c *testCase, s step) error { return c.box(s).SecretSet(s.str("key"), s.str("value")) }),
		"secret_list": func(c *testCase, s step) (any, error) {
			secrets, err := c.box(s).SecretList()
			out := object{}
			for _, secret := range secrets {
				key, _ := secret.Str("key")
				out[key], _ = secret.Str("value")
			}
			return out, err
		},
		"secret_remove": done(func(c *testCase, s step) error { return c.box(s).SecretRemove(s.str("key")) }),
		"snapshot_create": func(c *testCase, s step) (any, error) {
			snapshot, err := c.box(s).SnapshotCreate(s.str("snapshot"))
			id, _ := snapshot.Str("id")
			return id, err
		},
		"snapshots": func(c *testCase, _ step) (any, error) {
			list, err := c.client.Snapshots()
			return c.ours(list, err, "id")
		},
		"snapshot_restore": done(func(c *testCase, s step) error {
			c.names = append(c.names, s.str("to"))
			return c.box(s).SnapshotRestore(s.str("snapshot"), s.str("to"))
		}),
		"snapshot_remove": done(func(c *testCase, s step) error { return c.box(s).SnapshotRemove(s.str("snapshot")) }),
	}
}

func readJSON(path string, into any) error {
	data, err := os.ReadFile(path)
	if err != nil {
		return err
	}
	return json.Unmarshal(data, into)
}

// loadSteps reads a case. One that checks nothing is refused.
func loadSteps(folder, name string) ([]step, error) {
	var file struct{ Steps []step }
	if err := readJSON(filepath.Join(folder, name+".json"), &file); err != nil {
		return nil, err
	}
	if len(file.Steps) == 0 {
		return nil, fmt.Errorf("%s has no steps", name)
	}
	joined := map[string]bool{"": true}
	for _, s := range file.Steps {
		if s.str("op") == "join" {
			joined[s.str("of")] = true
		}
	}
	for _, s := range file.Steps {
		if !joined[s.str("start")] && (s["expect"] != nil || s["error"] != nil) {
			return nil, fmt.Errorf("%s: %s expects something and is never joined", name, s.str("start"))
		}
	}
	return file.Steps, nil
}

func loadCases(folder string) ([]string, error) {
	files, err := filepath.Glob(filepath.Join(folder, "*.json"))
	if err == nil && len(files) == 0 {
		err = fmt.Errorf("no cases in %s", folder)
	}
	for i := range files {
		files[i] = strings.TrimSuffix(filepath.Base(files[i]), ".json")
	}
	return files, err
}

func stepsOf(t *testing.T, name string) []step {
	t.Helper()
	steps, err := loadSteps(conformance+"/live", name)
	if err != nil {
		t.Fatal(err)
	}
	return steps
}

func cases(t *testing.T) []string {
	t.Helper()
	names, err := loadCases(conformance + "/live")
	if err != nil {
		t.Fatal(err)
	}
	return names
}

// missingOps has the steps live-methods.json says this SDK has no method for.
func missingOps(t *testing.T) []string {
	t.Helper()
	var file struct {
		Ops map[string]struct{ Missing []string }
	}
	if err := readJSON(conformance+"/live-methods.json", &file); err != nil {
		t.Fatal(err)
	}
	out := []string{}
	for op, entry := range file.Ops {
		if slices.Contains(entry.Missing, language) {
			out = append(out, op)
		}
	}
	slices.Sort(out)
	return out
}

func missingFor(t *testing.T, name string) []string {
	t.Helper()
	out := []string{}
	for _, s := range stepsOf(t, name) {
		op := s.str("op")
		if _, ok := ops[op]; !ok && op != "join" && !slices.Contains(out, op) {
			out = append(out, op)
		}
	}
	return out
}
