//go:build !windows

package winpipe

import "os"

// fullPath emulates GetFullPathNameW against the current directory. Off
// Windows the result only matters for tests: a pipe is dialled on Windows.
func fullPath(path string) string {
	cwd, err := os.Getwd()
	if err != nil {
		return path
	}
	return fullPathIn(path, cwd)
}
