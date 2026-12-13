//go:build !windows

package tests

import "net"

// listenEndpoint serves an endpoint path: a Unix socket.
func listenEndpoint(path string) (net.Listener, error) {
	return net.Listen("unix", path)
}
