//go:build windows

package winpipe

import (
	"net"
	"os"
	"runtime"
	"sync"
	"syscall"
)

// Listener is the server side of an endpoint: it creates the pipe (byte
// mode, overlapped, remote clients rejected) and then the endpoint file at
// the path, and removes the file on Close. The pipe gets the default security
// descriptor, which is enough for in-process test servers (the client's
// identity check step 1 passes). Used by the SDK's tests on Windows.
type Listener struct {
	path string
	name string

	mu        sync.Mutex
	pending   syscall.Handle
	accepting bool
	closed    bool
}

// Listen serves the endpoint path.
func Listen(path string) (*Listener, error) {
	name := PipeName(path)
	h, err := createInstance(name, true)
	if err != nil {
		return nil, &net.OpError{Op: "listen", Net: "pipe", Addr: Addr(name), Err: err}
	}
	f, err := os.OpenFile(path, os.O_CREATE|os.O_WRONLY|os.O_TRUNC, 0o600)
	if err != nil {
		syscall.CloseHandle(h)
		return nil, err
	}
	f.Close()
	return &Listener{path: path, name: name, pending: h}, nil
}

func createInstance(name string, first bool) (syscall.Handle, error) {
	name16, err := syscall.UTF16PtrFromString(name)
	if err != nil {
		return syscall.InvalidHandle, err
	}
	mode := uint32(pipeAccessDuplex | syscall.FILE_FLAG_OVERLAPPED)
	if first {
		mode |= fileFlagFirstPipeInstance
	}
	return createNamedPipe(name16, mode,
		pipeTypeByte|pipeReadmodeByte|pipeWait|pipeRejectRemoteClients,
		pipeUnlimitedInstances, pipeBuffer, pipeBuffer, 0)
}

// Accept waits for a client on the listening instance. The next instance is
// created before the connection is returned, so clients never find the pipe
// without a listener (they see ERROR_PIPE_BUSY and wait).
func (l *Listener) Accept() (net.Conn, error) {
	l.mu.Lock()
	if l.closed {
		l.mu.Unlock()
		return nil, net.ErrClosed
	}
	h := l.pending
	l.accepting = true
	l.mu.Unlock()

	err := l.connect(h)

	l.mu.Lock()
	defer l.mu.Unlock()
	l.accepting = false
	if l.closed {
		syscall.CloseHandle(h)
		l.pending = syscall.InvalidHandle
		return nil, net.ErrClosed
	}
	next, cerr := createInstance(l.name, false)
	if cerr != nil {
		// Without a listening instance the listener cannot go on.
		syscall.CloseHandle(h)
		l.pending = syscall.InvalidHandle
		l.closed = true
		return nil, &net.OpError{Op: "accept", Net: "pipe", Addr: Addr(l.name), Err: cerr}
	}
	l.pending = next
	if err != nil {
		syscall.CloseHandle(h)
		return nil, &net.OpError{Op: "accept", Net: "pipe", Addr: Addr(l.name), Err: err}
	}
	return newConn(h, l.name), nil
}

func (l *Listener) isClosed() bool {
	l.mu.Lock()
	defer l.mu.Unlock()
	return l.closed
}

// connect runs an overlapped ConnectNamedPipe, polling for Close.
func (l *Listener) connect(h syscall.Handle) error {
	ev, err := createEvent()
	if err != nil {
		return err
	}
	defer syscall.CloseHandle(ev)
	ov := &syscall.Overlapped{HEvent: ev}
	defer runtime.KeepAlive(ov)
	switch err := connectNamedPipe(h, ov); err {
	case nil, errorPipeConnected, errorNoData:
		// Connected (a client that already left reads as EOF later).
		return nil
	case errorIOPending:
	default:
		return err
	}
	for {
		s, werr := syscall.WaitForSingleObject(ev, 100)
		if werr != nil {
			syscall.CancelIoEx(h, ov)
			getOverlappedResult(h, ov, true)
			return werr
		}
		if s == waitObject0 {
			break
		}
		if l.isClosed() {
			syscall.CancelIoEx(h, ov)
			getOverlappedResult(h, ov, true)
			return net.ErrClosed
		}
	}
	_, err = getOverlappedResult(h, ov, true)
	switch err {
	case nil, errorPipeConnected, errorNoData:
		return nil
	case errorOperationAborted:
		return net.ErrClosed
	}
	return err
}

// Close removes the endpoint file and stops listening.
func (l *Listener) Close() error {
	l.mu.Lock()
	if l.closed {
		l.mu.Unlock()
		return nil
	}
	l.closed = true
	h := l.pending
	accepting := l.accepting
	if !accepting {
		l.pending = syscall.InvalidHandle
	}
	l.mu.Unlock()
	os.Remove(l.path)
	if !accepting && h != syscall.InvalidHandle {
		syscall.CloseHandle(h)
	}
	return nil
}

// Addr returns the pipe name.
func (l *Listener) Addr() net.Addr { return Addr(l.name) }
