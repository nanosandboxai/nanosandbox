//go:build windows

package winpipe

import (
	"fmt"
	"net"
	"os"
	"syscall"
	"time"
)

// BusyWait is how long Dial waits while every pipe instance is busy.
const BusyWait = 5 * time.Second

// Dial connects to the named pipe of endpoint path (spec 2.1) and returns it
// as a net.Conn:
//
//   - no file at path: an error satisfying errors.Is(err, fs.ErrNotExist),
//     without opening the pipe;
//   - opens the pipe with FILE_FLAG_OVERLAPPED | SECURITY_SQOS_PRESENT |
//     SECURITY_IDENTIFICATION; while every instance is busy
//     (ERROR_PIPE_BUSY) waits with WaitNamedPipeW, for up to BusyWait in
//     total, then fails with an error wrapping os.ErrDeadlineExceeded;
//   - verifies that the server runs as the current user before returning
//     (VerifyServerUser), else an error satisfying
//     errors.Is(err, fs.ErrPermission).
func Dial(path string) (net.Conn, error) {
	return DialBusyWait(path, BusyWait)
}

// DialBusyWait is Dial with a custom busy wait.
func DialBusyWait(path string, busyWait time.Duration) (net.Conn, error) {
	if _, err := os.Stat(path); err != nil {
		return nil, &net.OpError{Op: "dial", Net: "pipe", Addr: Addr(path), Err: err}
	}
	name := PipeName(path)
	name16, err := syscall.UTF16PtrFromString(name)
	if err != nil {
		return nil, &net.OpError{Op: "dial", Net: "pipe", Addr: Addr(name), Err: err}
	}
	deadline := time.Now().Add(busyWait)
	flags := uint32(syscall.FILE_FLAG_OVERLAPPED | securitySQOSPresent | securityIdentification)
	for {
		h, err := syscall.CreateFile(name16, syscall.GENERIC_READ|syscall.GENERIC_WRITE, 0, nil, syscall.OPEN_EXISTING, flags, 0)
		if err == nil {
			if verr := VerifyServerUser(h, name); verr != nil {
				syscall.CloseHandle(h)
				return nil, &net.OpError{Op: "dial", Net: "pipe", Addr: Addr(name), Err: verr}
			}
			return newConn(h, name), nil
		}
		if err != errorPipeBusy {
			return nil, &net.OpError{Op: "dial", Net: "pipe", Addr: Addr(name), Err: &os.PathError{Op: "open", Path: name, Err: err}}
		}
		left := time.Until(deadline)
		if left <= 0 {
			return nil, &net.OpError{Op: "dial", Net: "pipe", Addr: Addr(name),
				Err: fmt.Errorf("all instances of named pipe %s stayed busy for %v: %w", name, busyWait, os.ErrDeadlineExceeded)}
		}
		ms := left.Milliseconds()
		if ms < 1 {
			ms = 1
		}
		// Returns early when an instance frees up; a failure here is
		// re-evaluated by the next CreateFile.
		_ = waitNamedPipe(name16, uint32(ms))
	}
}
