//go:build windows

package winpipe

import (
	"errors"
	"io"
	"io/fs"
	"net"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"
)

func listen(t *testing.T) (*Listener, string) {
	t.Helper()
	path := filepath.Join(t.TempDir(), "helper.sock")
	l, err := Listen(path)
	if err != nil {
		t.Fatalf("listen: %v", err)
	}
	t.Cleanup(func() { l.Close() })
	return l, path
}

func acceptAsync(l *Listener) chan net.Conn {
	ch := make(chan net.Conn, 1)
	go func() {
		c, err := l.Accept()
		if err != nil {
			close(ch)
			return
		}
		ch <- c
	}()
	return ch
}

func TestListenCreatesEndpointFileAndCloseRemovesIt(t *testing.T) {
	l, path := listen(t)
	if _, err := os.Stat(path); err != nil {
		t.Fatalf("endpoint file: %v", err)
	}
	if got := l.Addr().String(); got != PipeName(path) || !strings.HasPrefix(got, PipePrefix) {
		t.Fatalf("addr %q", got)
	}
	l.Close()
	if _, err := os.Stat(path); !errors.Is(err, fs.ErrNotExist) {
		t.Fatalf("endpoint file still there: %v", err)
	}
}

func TestDialMissingEndpointIsNotExist(t *testing.T) {
	_, err := Dial(filepath.Join(t.TempDir(), "missing.sock"))
	if !errors.Is(err, fs.ErrNotExist) {
		t.Fatalf("want fs.ErrNotExist, got %v", err)
	}
}

func TestDialFileWithoutPipeFails(t *testing.T) {
	path := filepath.Join(t.TempDir(), "stale.sock")
	if err := os.WriteFile(path, nil, 0o600); err != nil {
		t.Fatal(err)
	}
	if _, err := Dial(path); err == nil {
		t.Fatal("dial of a stale endpoint file succeeded")
	}
}

func TestRoundTripEOFAndConcurrentReadWrite(t *testing.T) {
	l, path := listen(t)
	accepted := acceptAsync(l)
	c, err := Dial(path)
	if err != nil {
		t.Fatalf("dial: %v", err)
	}
	defer c.Close()
	s := <-accepted
	if s == nil {
		t.Fatal("accept failed")
	}

	// A read blocked in one goroutine must not stall writes in another.
	got := make(chan string, 1)
	go func() {
		buf := make([]byte, 64)
		n, _ := c.Read(buf)
		got <- string(buf[:n])
	}()
	time.Sleep(100 * time.Millisecond)
	done := make(chan error, 1)
	go func() {
		_, err := c.Write([]byte("ping\n"))
		done <- err
	}()
	select {
	case err := <-done:
		if err != nil {
			t.Fatalf("write: %v", err)
		}
	case <-time.After(5 * time.Second):
		t.Fatal("write blocked behind a pending read")
	}
	buf := make([]byte, 64)
	n, err := s.Read(buf)
	if err != nil || string(buf[:n]) != "ping\n" {
		t.Fatalf("server read %q %v", buf[:n], err)
	}
	if _, err := s.Write([]byte("pong\n")); err != nil {
		t.Fatalf("server write: %v", err)
	}
	if r := <-got; r != "pong\n" {
		t.Fatalf("client read %q", r)
	}
	s.Close()
	if n, err := c.Read(buf); n != 0 || err != io.EOF {
		t.Fatalf("want EOF, got %d %v", n, err)
	}
}

func TestReadDeadlineAndCloseUnblocks(t *testing.T) {
	l, path := listen(t)
	accepted := acceptAsync(l)
	c, err := Dial(path)
	if err != nil {
		t.Fatalf("dial: %v", err)
	}
	s := <-accepted
	if s == nil {
		t.Fatal("accept failed")
	}
	defer s.Close()
	if err := c.SetReadDeadline(time.Now().Add(150 * time.Millisecond)); err != nil {
		t.Fatalf("deadline unsupported: %v", err)
	}
	buf := make([]byte, 8)
	start := time.Now()
	if _, err := c.Read(buf); !errors.Is(err, os.ErrDeadlineExceeded) {
		t.Fatalf("want deadline exceeded, got %v", err)
	}
	if time.Since(start) > 3*time.Second {
		t.Fatal("deadline fired late")
	}
	c.SetReadDeadline(time.Time{})
	res := make(chan error, 1)
	go func() {
		_, err := c.Read(buf)
		res <- err
	}()
	time.Sleep(100 * time.Millisecond)
	c.Close()
	select {
	case err := <-res:
		if err == nil {
			t.Fatal("read after close returned no error")
		}
	case <-time.After(5 * time.Second):
		t.Fatal("close did not unblock a pending read")
	}
}

func TestBusyWait(t *testing.T) {
	l, path := listen(t)
	// The only instance is taken by a client nobody accepted yet.
	first, err := Dial(path)
	if err != nil {
		t.Fatalf("first dial: %v", err)
	}
	defer first.Close()
	start := time.Now()
	_, err = DialBusyWait(path, 300*time.Millisecond)
	if !errors.Is(err, os.ErrDeadlineExceeded) {
		t.Fatalf("want busy timeout, got %v", err)
	}
	if el := time.Since(start); el < 250*time.Millisecond || el > 4*time.Second {
		t.Fatalf("busy wait took %v", el)
	}
	// Accepting frees a new instance; a waiting dial then gets through.
	go func() {
		time.Sleep(300 * time.Millisecond)
		if c, err := l.Accept(); err == nil {
			defer c.Close()
			time.Sleep(2 * time.Second)
		}
	}()
	second, err := Dial(path)
	if err != nil {
		t.Fatalf("dial while busy: %v", err)
	}
	second.Close()
}

func TestRelativeEndpointPath(t *testing.T) {
	dir := t.TempDir()
	t.Chdir(dir)
	l, err := Listen("rel.sock")
	if err != nil {
		t.Fatalf("listen: %v", err)
	}
	defer l.Close()
	if l.Addr().String() != PipeName(filepath.Join(dir, "rel.sock")) {
		t.Fatalf("relative %s != absolute %s", l.Addr(), PipeName(filepath.Join(dir, "rel.sock")))
	}
	accepted := acceptAsync(l)
	c, err := Dial("rel.sock")
	if err != nil {
		t.Fatalf("dial: %v", err)
	}
	c.Close()
	if s := <-accepted; s != nil {
		s.Close()
	}
}

func TestAcceptUnblocksOnClose(t *testing.T) {
	l, _ := listen(t)
	res := make(chan error, 1)
	go func() {
		_, err := l.Accept()
		res <- err
	}()
	time.Sleep(100 * time.Millisecond)
	l.Close()
	select {
	case err := <-res:
		if !errors.Is(err, net.ErrClosed) {
			t.Fatalf("want net.ErrClosed, got %v", err)
		}
	case <-time.After(5 * time.Second):
		t.Fatal("accept not unblocked by close")
	}
}
