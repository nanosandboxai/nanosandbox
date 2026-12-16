//go:build windows

package winpipe

import (
	"syscall"
	"unsafe"
)

// Win32 constants (numeric, as syscall does not export all of them).
const (
	securitySQOSPresent    = 0x00100000
	securityIdentification = 0x00010000 // SecurityIdentification << 16

	pipeAccessDuplex          = 0x00000003
	fileFlagFirstPipeInstance = 0x00080000
	pipeTypeByte              = 0x00000000
	pipeReadmodeByte          = 0x00000000
	pipeWait                  = 0x00000000
	pipeRejectRemoteClients   = 0x00000008
	pipeUnlimitedInstances    = 255
	pipeBuffer                = 64 * 1024

	processQueryLimitedInformation = 0x1000
	seKernelObject                 = 6
	ownerSecurityInformation       = 0x00000001

	waitObject0 = 0x00000000

	errorPipeBusy         = syscall.Errno(231)
	errorNoData           = syscall.Errno(232)
	errorPipeNotConnected = syscall.Errno(233)
	errorPipeConnected    = syscall.Errno(535)
	errorOperationAborted = syscall.Errno(995)
	errorIOPending        = syscall.Errno(997)
)

var (
	modkernel32 = syscall.NewLazyDLL("kernel32.dll")
	modadvapi32 = syscall.NewLazyDLL("advapi32.dll")

	procWaitNamedPipeW              = modkernel32.NewProc("WaitNamedPipeW")
	procGetNamedPipeServerProcessID = modkernel32.NewProc("GetNamedPipeServerProcessId")
	procCreateNamedPipeW            = modkernel32.NewProc("CreateNamedPipeW")
	procConnectNamedPipe            = modkernel32.NewProc("ConnectNamedPipe")
	procCreateEventW                = modkernel32.NewProc("CreateEventW")
	procGetOverlappedResult         = modkernel32.NewProc("GetOverlappedResult")
	procEqualSid                    = modadvapi32.NewProc("EqualSid")
	procGetSecurityInfo             = modadvapi32.NewProc("GetSecurityInfo")
)

// lastErr turns the error of a failed Win32 call into a non-nil error.
func lastErr(e error) error {
	if errno, ok := e.(syscall.Errno); ok && errno == 0 {
		return syscall.EINVAL
	}
	return e
}

func waitNamedPipe(name *uint16, timeoutMs uint32) error {
	r, _, e := procWaitNamedPipeW.Call(uintptr(unsafe.Pointer(name)), uintptr(timeoutMs))
	if r == 0 {
		return lastErr(e)
	}
	return nil
}

func getNamedPipeServerProcessID(h syscall.Handle) (uint32, error) {
	var pid uint32
	r, _, e := procGetNamedPipeServerProcessID.Call(uintptr(h), uintptr(unsafe.Pointer(&pid)))
	if r == 0 {
		return 0, lastErr(e)
	}
	return pid, nil
}

func createNamedPipe(name *uint16, openMode, pipeMode, maxInstances, outSize, inSize, defaultTimeout uint32) (syscall.Handle, error) {
	r, _, e := procCreateNamedPipeW.Call(
		uintptr(unsafe.Pointer(name)),
		uintptr(openMode),
		uintptr(pipeMode),
		uintptr(maxInstances),
		uintptr(outSize),
		uintptr(inSize),
		uintptr(defaultTimeout),
		0,
	)
	h := syscall.Handle(r)
	if h == syscall.InvalidHandle {
		return syscall.InvalidHandle, lastErr(e)
	}
	return h, nil
}

// connectNamedPipe starts an overlapped ConnectNamedPipe; the error is the
// raw last error (ERROR_IO_PENDING, ERROR_PIPE_CONNECTED, ...) or nil.
func connectNamedPipe(h syscall.Handle, ov *syscall.Overlapped) error {
	r, _, e := procConnectNamedPipe.Call(uintptr(h), uintptr(unsafe.Pointer(ov)))
	if r == 0 {
		return lastErr(e)
	}
	return nil
}

func createEvent() (syscall.Handle, error) {
	// Manual-reset, initially non-signalled, unnamed.
	r, _, e := procCreateEventW.Call(0, 1, 0, 0)
	if r == 0 {
		return 0, lastErr(e)
	}
	return syscall.Handle(r), nil
}

func getOverlappedResult(h syscall.Handle, ov *syscall.Overlapped, wait bool) (uint32, error) {
	var n uint32
	var w uintptr
	if wait {
		w = 1
	}
	r, _, e := procGetOverlappedResult.Call(uintptr(h), uintptr(unsafe.Pointer(ov)), uintptr(unsafe.Pointer(&n)), w)
	if r == 0 {
		return n, lastErr(e)
	}
	return n, nil
}

func equalSid(a, b *syscall.SID) bool {
	r, _, _ := procEqualSid.Call(uintptr(unsafe.Pointer(a)), uintptr(unsafe.Pointer(b)))
	return r != 0
}

// pipeOwner returns the owner SID of a kernel object and the security
// descriptor holding it, which the caller must LocalFree.
func pipeOwner(h syscall.Handle) (*syscall.SID, syscall.Handle, error) {
	var owner *syscall.SID
	var sd syscall.Handle
	r, _, _ := procGetSecurityInfo.Call(
		uintptr(h),
		seKernelObject,
		ownerSecurityInformation,
		uintptr(unsafe.Pointer(&owner)),
		0,
		0,
		0,
		uintptr(unsafe.Pointer(&sd)),
	)
	if r != 0 {
		return nil, 0, syscall.Errno(r)
	}
	if owner == nil {
		if sd != 0 {
			syscall.LocalFree(sd)
		}
		return nil, 0, syscall.Errno(1338) // ERROR_INVALID_SECURITY_DESCR
	}
	return owner, sd, nil
}
