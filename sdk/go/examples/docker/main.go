// Command docker creates a microVM with Docker enabled, waits for dockerd, and
// runs `docker run hello-world` inside it.
//
//	go run ./sdk/go/examples/docker [socket]
//
// Endpoint: the first argument, else NANOSB_SOCKET, else a helper started
// with StartRuntime. Image: NANOSB_DOCKER_IMAGE (default
// ghcr.io/nanosandboxai/nanosandbox/claude-docker:5f7d67a). Exits 2 when the
// helper does not advertise the "docker" capability.
package main

import (
	"errors"
	"fmt"
	"os"
	"strings"
	"time"

	"github.com/nanosandboxai/nanosandbox/sdk/go/nanosandbox"
)

const (
	lang           = "go"
	dockerdTimeout = 180 * time.Second
	dockerdPoll    = 3 * time.Second
)

// errNoDocker marks a helper without the "docker" capability (exit code 2).
var errNoDocker = errors.New("docker capability not advertised by this helper")

func main() {
	err := run()
	if errors.Is(err, errNoDocker) {
		fmt.Println(err)
		os.Exit(2)
	}
	if err != nil {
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

// waitForDockerd runs `docker info` every 3 s until it exits 0, for up to
// 180 s, and returns the seconds it took.
func waitForDockerd(box *nanosandbox.Sandbox) (int, error) {
	start := time.Now()
	deadline := start.Add(dockerdTimeout)
	for {
		out, err := box.Exec("docker", []string{"info"})
		if err != nil {
			return 0, fmt.Errorf("docker info: %w", err)
		}
		code, _ := out.Int("exit_code")
		if code == 0 {
			return int(time.Since(start).Round(time.Second) / time.Second), nil
		}
		if time.Now().Add(dockerdPoll).After(deadline) {
			stderr, _ := out.Str("stderr")
			return 0, fmt.Errorf("dockerd not ready after %d s (last docker info exit=%d: %s)",
				int(dockerdTimeout/time.Second), code, strings.TrimSpace(stderr))
		}
		time.Sleep(dockerdPoll)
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
	name := fmt.Sprintf("example-docker-%s-%d", lang, os.Getpid())
	image := os.Getenv("NANOSB_DOCKER_IMAGE")
	if image == "" {
		image = "ghcr.io/nanosandboxai/nanosandbox/claude-docker:5f7d67a"
	}

	fmt.Printf("protocol: %s\n", client.ProtocolVersion())
	fmt.Printf("capabilities: %s\n", strings.Join(client.Capabilities(), ","))
	if !client.Supports("docker") {
		return errNoDocker
	}

	defer cleanup(client, name)

	docker := nanosandbox.JsonObjectValue()
	docker.Set("enabled", nanosandbox.JsonBoolValue(true))
	docker.Set("data_size_bytes", nanosandbox.JsonIntValue(4294967296))
	spec := nanosandbox.JsonObjectValue()
	spec.Set("image", nanosandbox.JsonStringValue(image))
	spec.Set("name", nanosandbox.JsonStringValue(name))
	spec.Set("cpus", nanosandbox.JsonIntValue(2))
	spec.Set("memory_mb", nanosandbox.JsonIntValue(3072))
	spec.Set("user", nanosandbox.JsonStringValue("developer"))
	spec.Set("home", nanosandbox.JsonStringValue("/home/developer"))
	spec.Set("detached", nanosandbox.JsonBoolValue(true))
	spec.Set("docker", docker)
	box, err := client.Create(spec)
	if err != nil {
		return fmt.Errorf("create: %w", err)
	}
	state, err := box.State()
	if err != nil {
		return fmt.Errorf("status: %w", err)
	}
	fmt.Printf("created %s (%s)\n", name, state)

	secs, err := waitForDockerd(box)
	if err != nil {
		return err
	}
	fmt.Printf("dockerd ready after %d s\n", secs)

	out, err := box.Exec("docker", []string{"run", "--rm", "--network", "host", "hello-world"})
	if err != nil {
		return fmt.Errorf("docker run: %w", err)
	}
	code, _ := out.Int("exit_code")
	stdout, _ := out.Str("stdout")
	fmt.Printf("docker run exit=%d\n", code)
	printLines(stdout)
	if code != 0 {
		stderr, _ := out.Str("stderr")
		return fmt.Errorf("docker run failed: %s", stderr)
	}
	if !strings.Contains(stdout, "Hello from Docker!") {
		return errors.New(`docker run output lacks "Hello from Docker!"`)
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
