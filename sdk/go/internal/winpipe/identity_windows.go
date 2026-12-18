//go:build windows

package winpipe

import (
	"fmt"
	"io/fs"
	"runtime"
	"syscall"
)

// tokenUser returns the TOKEN_USER of a process.
func tokenUser(process syscall.Handle) (*syscall.Tokenuser, error) {
	var tok syscall.Token
	if err := syscall.OpenProcessToken(process, syscall.TOKEN_QUERY, &tok); err != nil {
		return nil, err
	}
	defer tok.Close()
	return tok.GetTokenUser()
}

// serverTokenUser is step 1: GetNamedPipeServerProcessId -> OpenProcess ->
// OpenProcessToken -> GetTokenInformation(TokenUser).
func serverTokenUser(h syscall.Handle) (*syscall.Tokenuser, error) {
	pid, err := getNamedPipeServerProcessID(h)
	if err != nil {
		return nil, err
	}
	process, err := syscall.OpenProcess(processQueryLimitedInformation, false, pid)
	if err != nil {
		return nil, err
	}
	defer syscall.CloseHandle(process)
	return tokenUser(process)
}

// VerifyServerUser runs the server identity check (spec 2.1 steps 1-3) on a
// connected client handle of pipe. It returns nil only when the server runs
// as the current token user (or, when its token cannot be read for lack of
// access, the pipe is owned by the current token user); otherwise an error
// naming pipe that satisfies errors.Is(err, fs.ErrPermission).
func VerifyServerUser(h syscall.Handle, pipe string) error {
	process, err := syscall.GetCurrentProcess()
	if err != nil {
		return unverifiedServer(pipe, err)
	}
	me, err := tokenUser(process)
	if err != nil {
		return fmt.Errorf("cannot read the current user of named pipe client %s: %w: %w", pipe, fs.ErrPermission, err)
	}
	defer runtime.KeepAlive(me)
	return JudgeServer(pipe,
		func() (bool, error) {
			server, err := serverTokenUser(h)
			if err != nil {
				return false, err
			}
			same := equalSid(me.User.Sid, server.User.Sid)
			runtime.KeepAlive(server)
			return same, nil
		},
		func() (bool, error) {
			owner, sd, err := pipeOwner(h)
			if err != nil {
				return false, err
			}
			defer syscall.LocalFree(sd)
			return equalSid(me.User.Sid, owner), nil
		},
	)
}
