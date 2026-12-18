//go:build windows

package tests

import (
	"net"

	"github.com/nanosandboxai/nanosandbox/sdk/go/internal/winpipe"
)

// listenEndpoint serves an endpoint path: the named pipe it maps to plus the
// endpoint file (docs/protocol/protocol.md section 2.1).
func listenEndpoint(path string) (net.Listener, error) {
	return winpipe.Listen(path)
}
