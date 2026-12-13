package nanosandbox

import (
	"net"

	"github.com/nanosandboxai/nanosandbox/sdk/go/internal/winpipe"
)

// Dial opens a raw connection to the endpoint path; every connection of the
// SDK goes through it.
//
// macOS/Linux: a Unix stream socket. Windows: the named pipe the path maps to
// (WindowsPipeName), opened for overlapped I/O with identification-level
// impersonation, waiting up to 5 s while every instance is busy, and only
// after the server is verified to run as the current Windows user
// (docs/protocol/protocol.md section 2.1). On every OS a missing endpoint is
// an error satisfying errors.Is(err, fs.ErrNotExist); on Windows a server of
// another user is an error satisfying errors.Is(err, fs.ErrPermission).
// Reads and writes may run concurrently from different goroutines, and
// deadlines work, on both transports.
func Dial(path string) (net.Conn, error) {
	return dial(path)
}

// WindowsPipeName returns the named pipe `\\.\pipe\nanosb-<h>` that an
// endpoint path names on Windows: <h> is the first 16 hex characters of the
// SHA-256 of the normalised path (docs/protocol/protocol.md section 2.1).
// Pure Go, available on every OS. A relative path is resolved against the
// current directory like GetFullPathNameW.
func WindowsPipeName(path string) string {
	return winpipe.PipeName(path)
}
