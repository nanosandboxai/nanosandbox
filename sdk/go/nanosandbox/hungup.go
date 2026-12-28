package nanosandbox

import (
	"errors"
	"io"
	"syscall"
)

// hungUp reports whether a write failed because the other side hung up.
func hungUp(err error) bool {
	for _, gone := range append([]error{syscall.EPIPE, syscall.ECONNRESET, syscall.ENOTCONN, io.ErrClosedPipe}, pipeGone...) {
		if errors.Is(err, gone) {
			return true
		}
	}
	return false
}
