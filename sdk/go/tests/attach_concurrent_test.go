// attach_concurrent_test.go — one goroutine reads an attach session while
// another writes to it (run it with -race too).
package tests

import (
	"bufio"
	"errors"
	"fmt"
	"net"
	"os"
	"sort"
	"strings"
	"syscall"
	"testing"
	"time"

	"github.com/nanosandboxai/nanosandbox/sdk/go/nanosandbox"
)

// echoConsole serves attach sessions whose console prints each input before
// it is acked and, for every third input, once more after. "exit" ends it;
// "end" and "fail" end it, with an exit or an error, in place of the ack. After
// a resize to one column it reads the first byte of what comes, sends an error
// and hangs up.
func echoConsole(conn net.Conn) {
	defer conn.Close()
	in := bufio.NewScanner(conn)
	in.Buffer(nil, 1<<20)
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
		case data == "end":
			answer = `{"type":"guest","event":"exit","code":0}` + "\n"
		case data == "fail":
			answer = `{"type":"error","code":"io","message":"gone"}` + "\n"
		case rtype == "attach_resize" && strings.Contains(in.Text(), `"cols":1,`):
			conn.Write([]byte(ok))
			conn.Read(make([]byte, 1))
			conn.Write([]byte(`{"type":"error","code":"io","message":"gone"}` + "\n"))
			return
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

// consoleSession opens an attach session on an echoConsole.
func consoleSession(t *testing.T) *nanosandbox.AttachSession {
	path := nextHelperPath()
	listener, err := listenEndpoint(path)
	if err != nil {
		t.Fatalf("listen: %v", err)
	}
	t.Cleanup(func() {
		listener.Close()
		os.Remove(path)
	})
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
	t.Cleanup(session.Close)
	return session
}

type readResult struct {
	data []string
	err  error
}

// readToEnd reads the session in a goroutine until its end or an error.
func readToEnd(session *nanosandbox.AttachSession) <-chan readResult {
	done := make(chan readResult, 1)
	go func() {
		var got readResult
		for {
			ev, err := session.ReadEvents()
			if err != nil || ev.IsNull() {
				got.err = err
				done <- got
				return
			}
			data, _ := ev.Str("data")
			got.data = append(got.data, data)
		}
	}()
	time.Sleep(100 * time.Millisecond) // it waits for a frame now
	return done
}

func within[T any](t *testing.T, done <-chan T) T {
	t.Helper()
	select {
	case v := <-done:
		return v
	case <-time.After(30 * time.Second):
		t.Fatal("the session is stuck")
		panic("unreachable")
	}
}

func inBackground(f func() error) <-chan error {
	done := make(chan error, 1)
	go func() { done <- f() }()
	return done
}

func wantCode(t *testing.T, err error, code string) {
	t.Helper()
	nerr, ok := errorsAsNanosb(err)
	if !ok || nerr.Code != code {
		t.Fatalf("got %v, want code %s", err, code)
	}
}

func TestAttachCloseWakesABlockedReader(t *testing.T) {
	session := consoleSession(t)
	reader := readToEnd(session)
	within(t, inBackground(func() error { session.Close(); return nil }))
	if got := within(t, reader); got.err == nil {
		t.Fatal("the reader got an end, not an error")
	}
}

func TestAttachEndWhileReaderAndWriterWait(t *testing.T) {
	session := consoleSession(t)
	reader := readToEnd(session)
	wantCode(t, within(t, inBackground(func() error { return session.SendInput([]byte("end")) })), "transport")
	if got := within(t, reader); got.err != nil {
		t.Fatalf("reader: %v", got.err)
	}
}

func TestAttachErrorWhileReaderAndWriterWait(t *testing.T) {
	session := consoleSession(t)
	reader := readToEnd(session)
	wantCode(t, within(t, inBackground(func() error { return session.SendInput([]byte("fail")) })), "io")
	if got := within(t, reader); got.err != nil {
		t.Fatalf("the error was given out twice: %v", got.err)
	}
}

func TestAttachErrorDuringASendThatFailsIsNotLost(t *testing.T) {
	for _, reads := range []bool{false, true} { // somebody else
		session := consoleSession(t)
		var reader <-chan readResult
		if reads {
			reader = readToEnd(session)
		}
		if err := session.Resize(1, 24); err != nil {
			t.Fatalf("resize: %v", err)
		}
		big := []byte(strings.Repeat("x", 16<<20))
		wantCode(t, within(t, inBackground(func() error { return session.SendInput(big) })), "io")
		if !reads {
			reader = readToEnd(session)
		}
		if got := within(t, reader); got.err != nil {
			t.Fatalf("the error was given out twice: %v", got.err)
		}
	}
}

// brokenWrites is a connection that ends for no reader.
type brokenWrites struct {
	net.Conn
	err error
}

func (b brokenWrites) Write([]byte) (int, error) { return 0, b.err }

// A send fails, and the connection does not end: with and without somebody who
// reads. One that fails for another reason fails at once.
func TestAttachReasonThatNeverComesIsNotWaitedFor(t *testing.T) {
	for _, c := range []struct {
		err   error
		least time.Duration
	}{{os.ErrDeadlineExceeded, 0}, {syscall.EPIPE, 500 * time.Millisecond}} {
		for _, reads := range []bool{false, true} {
			session := consoleSession(t)
			session.Conn.Sock = brokenWrites{session.Conn.Sock, c.err}
			var reader <-chan readResult
			if reads {
				reader = readToEnd(session)
			}
			began := time.Now()
			if err := within(t, inBackground(func() error { return session.SendInput([]byte("x")) })); !errors.Is(err, c.err) {
				t.Fatalf("got %v, want %v", err, c.err)
			}
			if took := time.Since(began); took < c.least || took > c.least+5*time.Second {
				t.Fatalf("%v, somebody reads: %v: %v", c.err, reads, took)
			}
			session.Close()
			if reads && within(t, reader).err == nil {
				t.Fatal("the reader got an end, not an error")
			}
		}
	}
}

// Also with another writer: no frame of it comes between them.
func TestAttachLargeInputGoesInFrames(t *testing.T) {
	session := consoleSession(t)
	reader := readToEnd(session)
	var b strings.Builder
	for i := 0; i < 40000; i++ {
		fmt.Fprintf(&b, "%d\u20ac", i)
	}
	text := b.String()
	large := inBackground(func() error { return session.SendInput([]byte(text)) })
	other := inBackground(func() error {
		for i := 0; i < 20; i++ {
			if err := session.SendInput([]byte("other")); err != nil {
				return err
			}
		}
		return nil
	})
	for _, w := range []<-chan error{large, other} {
		if err := within(t, w); err != nil {
			t.Fatal(err)
		}
	}
	if err := session.SendInput([]byte("exit")); err != nil {
		t.Fatal(err)
	}
	got := within(t, reader)
	if got.err != nil {
		t.Fatal(got.err)
	}
	frames, last, whole := 0, "", ""
	for _, d := range got.data {
		if d == "other" || d == last {
			continue
		}
		if len(d) > 64*1024 {
			t.Fatalf("a frame of %d bytes", len(d))
		}
		frames, last, whole = frames+1, d, whole+d
	}
	if frames < 4 || whole != text {
		t.Fatalf("the input is damaged: %d frames, %d of %d bytes", frames, len(whole), len(text))
	}
}

func TestAttachTwoWriters(t *testing.T) {
	session := consoleSession(t)
	reader := readToEnd(session)
	const inputs = 1000
	write := func(name string) <-chan error {
		return inBackground(func() error {
			for i := 0; i < inputs; i++ {
				if err := session.SendInput([]byte(fmt.Sprintf("%s%d", name, i))); err != nil {
					return err
				}
			}
			return nil
		})
	}
	a, b := write("a"), write("b")
	if err := errors.Join(within(t, a), within(t, b)); err != nil {
		t.Fatal(err)
	}
	if err := session.SendInput([]byte("exit")); err != nil {
		t.Fatal(err)
	}
	got := within(t, reader)
	if got.err != nil {
		t.Fatal(got.err)
	}
	seen := map[string]bool{}
	for _, d := range got.data {
		seen[d] = true
	}
	var missing []string
	for i := 0; i < inputs; i++ {
		for _, name := range []string{"a", "b"} {
			if d := fmt.Sprintf("%s%d", name, i); !seen[d] {
				missing = append(missing, d)
			}
		}
	}
	sort.Strings(missing)
	if len(missing) > 0 {
		t.Fatalf("lost: %v", missing)
	}
}

func TestAttachReadsAndWritesAtTheSameTime(t *testing.T) {
	session := consoleSession(t)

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
