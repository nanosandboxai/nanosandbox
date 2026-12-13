//go:build windows

package nanosandbox

import (
	"net"

	"github.com/nanosandboxai/nanosandbox/sdk/go/internal/winpipe"
)

func dial(path string) (net.Conn, error) {
	return winpipe.Dial(path)
}
