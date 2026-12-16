//go:build windows

package winpipe

import "syscall"

// fullPath resolves a relative path with GetFullPathNameW.
func fullPath(path string) string {
	if p, err := syscall.FullPath(path); err == nil {
		return p
	}
	return path
}
