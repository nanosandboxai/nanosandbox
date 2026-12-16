// Command quickstart creates a microVM, runs a command, uses the filesystem
// and logs, then stops and removes it.
//
//	go run ./sdk/go/examples/quickstart [socket]
//
// Endpoint: the first argument, else NANOSB_SOCKET, else a helper started
// with StartRuntime (provisioned on first use). Image: NANOSB_EXAMPLE_IMAGE
// (default docker.io/library/alpine:latest). Runs unchanged on macOS, Linux
// and Windows (on Windows the socket path names a named pipe).
package main

import (
	"errors"
	"fmt"
	"os"
	"strings"
	"time"

	"github.com/nanosandboxai/nanosandbox/sdk/go/nanosandbox"
)

const lang = "go"

func main() {
	if err := run(); err != nil {
		fmt.Fprintf(os.Stderr, "error: %v\n", err)
		os.Exit(1)
	}
	fmt.Println("OK")
}

// openEndpoint connects to the given endpoint, or starts a ManagedRuntime.
func openEndpoint() (*nanosandbox.SandboxClient, *nanosandbox.ManagedRuntime, error) {
	path := ""
	if len(os.Args) > 1 {
		path = os.Args[1]
	}
	if path == "" {
		path = os.Getenv("NANOSB_SOCKET")
	}
	if path != "" {
		fmt.Printf("mode: connect %s\n", path)
		client, err := nanosandbox.Connect(path)
		return client, nil, err
	}
	rt, err := nanosandbox.StartRuntime(15 * time.Second)
	if err != nil {
		return nil, nil, err
	}
	fmt.Printf("mode: managed %s\n", rt.Socket)
	client, err := nanosandbox.Connect(rt.Socket)
	if err != nil {
		rt.Close()
		return nil, nil, err
	}
	return client, rt, nil
}

func printLines(text string) {
	for _, line := range strings.Split(strings.ReplaceAll(text, "\r\n", "\n"), "\n") {
		if line != "" {
			fmt.Printf("  | %s\n", line)
		}
	}
}

// cleanup removes the sandbox if it still exists (best effort).
func cleanup(client *nanosandbox.SandboxClient, name string) {
	if _, err := client.Get(name); err != nil {
		var nerr *nanosandbox.NanosbError
		if errors.As(err, &nerr) && nerr.IsNotFound() {
			return
		}
	}
	if err := client.Sandbox(name).Remove(true); err != nil {
		fmt.Fprintf(os.Stderr, "cleanup: remove %s: %v\n", name, err)
	}
}

func run() error {
	client, rt, err := openEndpoint()
	if err != nil {
		return err
	}
	if rt != nil {
		defer rt.Close()
	}
	name := fmt.Sprintf("example-%s-%d", lang, os.Getpid())
	image := os.Getenv("NANOSB_EXAMPLE_IMAGE")
	if image == "" {
		image = "docker.io/library/alpine:latest"
	}

	fmt.Printf("protocol: %s\n", client.ProtocolVersion())
	fmt.Printf("capabilities: %s\n", strings.Join(client.Capabilities(), ","))

	defer cleanup(client, name)

	spec := nanosandbox.JsonObjectValue()
	spec.Set("image", nanosandbox.JsonStringValue(image))
	spec.Set("name", nanosandbox.JsonStringValue(name))
	spec.Set("cpus", nanosandbox.JsonIntValue(1))
	spec.Set("memory_mb", nanosandbox.JsonIntValue(512))
	spec.Set("detached", nanosandbox.JsonBoolValue(true))
	box, err := client.Create(spec)
	if err != nil {
		return fmt.Errorf("create: %w", err)
	}
	state, err := box.State()
	if err != nil {
		return fmt.Errorf("status: %w", err)
	}
	fmt.Printf("created %s (%s)\n", name, state)

	out, err := box.Exec("sh", []string{"-c", fmt.Sprintf("echo hello from %s SDK; uname -sm", lang)})
	if err != nil {
		return fmt.Errorf("exec: %w", err)
	}
	code, _ := out.Int("exit_code")
	stdout, _ := out.Str("stdout")
	fmt.Printf("exec exit=%d\n", code)
	printLines(stdout)
	if code != 0 {
		stderr, _ := out.Str("stderr")
		return fmt.Errorf("exec failed: %s", stderr)
	}

	content := fmt.Sprintf("written by the %s SDK\n", lang)
	if err := box.FsWrite("/tmp/example.txt", []byte(content), false); err != nil {
		return fmt.Errorf("fs write: %w", err)
	}
	readBack, err := box.FsReadToString("/tmp/example.txt")
	if err != nil {
		return fmt.Errorf("fs read: %w", err)
	}
	fmt.Printf("fs read: %s\n", strings.TrimSpace(readBack))
	if readBack != content {
		return fmt.Errorf("fs read mismatch: %q != %q", readBack, content)
	}

	lines, err := box.Logs(5)
	if err != nil {
		return fmt.Errorf("logs: %w", err)
	}
	fmt.Printf("logs: %d lines\n", len(lines))
	for _, line := range lines {
		data, _ := line.Str("data")
		fmt.Printf("  | %s\n", strings.TrimRight(data, "\r\n"))
	}

	if err := box.Stop(false); err != nil {
		return fmt.Errorf("stop: %w", err)
	}
	fmt.Println("stopped")
	if err := box.Remove(true); err != nil {
		return fmt.Errorf("remove: %w", err)
	}
	fmt.Println("removed")
	return nil
}
