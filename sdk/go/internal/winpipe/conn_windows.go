//go:build windows

package winpipe

import (
	"errors"
	"io"
	"net"
	"os"
	"syscall"
	"time"
)

// Addr is the net.Addr of a pipe connection: the pipe name.
type Addr string

// Network returns "pipe".
func (a Addr) Network() string { return "pipe" }

// String returns the pipe name.
func (a Addr) String() string { return string(a) }

// Conn is a connected named-pipe handle as a net.Conn. The handle is opened
// for overlapped I/O and handed to os.NewFile, which associates it with the
// Go runtime's I/O completion port: reads and writes from different
// goroutines run concurrently, deadlines work, and Close cancels pending
// I/O.
type Conn struct {
	f    *os.File
	addr Addr
}

func newConn(h syscall.Handle, name string) *Conn {
	return &Conn{f: os.NewFile(uintptr(h), name), addr: Addr(name)}
}

// Read reads from the pipe; the end of the stream (the peer closed or
// disconnected) is io.EOF.
func (c *Conn) Read(b []byte) (int, error) {
	n, err := c.f.Read(b)
	if err != nil && n == 0 && isEOFError(err) {
		return 0, io.EOF
	}
	return n, err
}

func isEOFError(err error) bool {
	var errno syscall.Errno
	if errors.As(err, &errno) {
		return errno == syscall.ERROR_BROKEN_PIPE || errno == errorPipeNotConnected || errno == errorNoData
	}
	return false
}

// Write writes to the pipe.
func (c *Conn) Write(b []byte) (int, error) { return c.f.Write(b) }

// Close closes the handle, cancelling pending I/O in other goroutines.
func (c *Conn) Close() error { return c.f.Close() }

// LocalAddr returns the pipe name.
func (c *Conn) LocalAddr() net.Addr { return c.addr }

// RemoteAddr returns the pipe name.
func (c *Conn) RemoteAddr() net.Addr { return c.addr }

// SetDeadline sets the read and write deadlines.
func (c *Conn) SetDeadline(t time.Time) error { return c.f.SetDeadline(t) }

// SetReadDeadline sets the read deadline (os.ErrDeadlineExceeded on expiry).
func (c *Conn) SetReadDeadline(t time.Time) error { return c.f.SetReadDeadline(t) }

// SetWriteDeadline sets the write deadline.
func (c *Conn) SetWriteDeadline(t time.Time) error { return c.f.SetWriteDeadline(t) }
