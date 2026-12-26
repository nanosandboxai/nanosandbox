// attach_concurrent_test.go — one goroutine reads an attach session while
// another writes to it (run it with -race too).
package tests

import (
	"bufio"
	"fmt"
	"net"
	"os"
	"testing"
	"time"

	"github.com/nanosandboxai/nanosandbox/sdk/go/nanosandbox"
)

// echoConsole serves attach sessions whose console prints each input before
// it is acked and, for every third input, once more after. "exit" ends it.
func echoConsole(conn net.Conn) {
	defer conn.Close()
	in := bufio.NewScanner(conn)
	n := 0
	for in.Scan() {
		req, err := nanosandbox.JsonParse(in.Text())
		if err != nil {
			return
		}
		rtype, _ := req.Str("type")
		data, _ := req.Str("data")
		ok := `{"type":"ok","version":"1"}` + "\n"
		out := `{"type":"guest","event":"stdout","data":"` + data + `"}` + "\n"
		answer := ok
		switch {
		case rtype == "hello":
			answer = `{"type":"hello_ok","protocol":"1.1.0","capabilities":["exec"]}` + "\n"
		case data == "exit":
			answer = ok + `{"type":"guest","event":"exit","code":0}` + "\n"
		case rtype == "attach_input":
			answer = out + ok
			if n%3 == 0 {
				answer += out
			}
			n++
		}
		if _, err := conn.Write([]byte(answer)); err != nil {
			return
		}
	}
}

func TestAttachReadsAndWritesAtTheSameTime(t *testing.T) {
	path := nextHelperPath()
	listener, err := listenEndpoint(path)
	if err != nil {
		t.Fatalf("listen: %v", err)
	}
	defer os.Remove(path)
	defer listener.Close()
	go func() {
		for {
			conn, aerr := listener.Accept()
			if aerr != nil {
				return
			}
			go echoConsole(conn)
		}
	}()
	client, err := nanosandbox.Connect(path)
	if err != nil {
		t.Fatalf("connect: %v", err)
	}
	session, err := client.Sandbox("a").AttachSession()
	if err != nil {
		t.Fatalf("attach: %v", err)
	}
	defer session.Close()

	const inputs = 3000
	done := make(chan error, 2)
	go func() {
		for i := 0; i < inputs; i++ {
			if werr := session.SendInput([]byte(fmt.Sprint(i))); werr != nil {
				done <- fmt.Errorf("input %d: %w", i, werr)
				return
			}
			if i%10 == 0 {
				if werr := session.Resize(80, 24); werr != nil {
					done <- fmt.Errorf("resize %d: %w", i, werr)
					return
				}
			}
		}
		done <- session.SendInput([]byte("exit"))
	}()
	go func() {
		for i := 0; i < inputs; i++ {
			for again := 0; again == 0 || (again == 1 && i%3 == 0); again++ {
				ev, rerr := session.ReadEvents()
				data, _ := ev.Str("data")
				if rerr != nil || data != fmt.Sprint(i) {
					done <- fmt.Errorf("output %d: got %q, %v", i, data, rerr)
					return
				}
			}
		}
		ev, rerr := session.ReadEvents()
		if rerr == nil && !ev.IsNull() {
			rerr = fmt.Errorf("output after the end")
		}
		done <- rerr
	}()
	for i := 0; i < 2; i++ {
		select {
		case derr := <-done:
			if derr != nil {
				t.Fatal(derr)
			}
		case <-time.After(30 * time.Second):
			t.Fatal("the session is stuck")
		}
	}
}
