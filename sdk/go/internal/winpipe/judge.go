package winpipe

import (
	"errors"
	"fmt"
	"io/fs"
	"syscall"
)

// errorAccessDenied is the Win32 ERROR_ACCESS_DENIED.
const errorAccessDenied = syscall.Errno(5)

// JudgeServer is the decision of the server identity check (spec 2.1 steps
// 1-3), free of OS calls:
//
//  1. serverIsMe (server process token user == our token user) succeeds:
//     accept if and only if it reports true.
//  2. It fails with ERROR_ACCESS_DENIED (5): accept if and only if ownerIsMe
//     (pipe owner SID == our token user) reports true.
//  3. Any other failure, or a failing ownerIsMe, rejects.
//
// A rejection is an error naming pipe that satisfies
// errors.Is(err, fs.ErrPermission).
func JudgeServer(pipe string, serverIsMe func() (bool, error), ownerIsMe func() (bool, error)) error {
	same, err := serverIsMe()
	if err == nil {
		if same {
			return nil
		}
		return foreignServer(pipe)
	}
	if !isAccessDenied(err) {
		return unverifiedServer(pipe, err)
	}
	same, err = ownerIsMe()
	if err != nil {
		return unverifiedServer(pipe, err)
	}
	if !same {
		return foreignServer(pipe)
	}
	return nil
}

func isAccessDenied(err error) bool {
	var errno syscall.Errno
	return errors.As(err, &errno) && errno == errorAccessDenied
}

func foreignServer(pipe string) error {
	return fmt.Errorf("named pipe %s is served by another user: %w", pipe, fs.ErrPermission)
}

func unverifiedServer(pipe string, cause error) error {
	return fmt.Errorf("cannot verify the server of named pipe %s: %w: %w", pipe, fs.ErrPermission, cause)
}
