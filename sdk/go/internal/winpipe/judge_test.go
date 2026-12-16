package winpipe

import (
	"errors"
	"io/fs"
	"strings"
	"syscall"
	"testing"
)

const testPipe = `\\.\pipe\nanosb-0123456789abcdef`

func ok(v bool) func() (bool, error) { return func() (bool, error) { return v, nil } }

func fail(err error) func() (bool, error) { return func() (bool, error) { return false, err } }

func mustNotCall(t *testing.T) func() (bool, error) {
	return func() (bool, error) {
		t.Fatal("owner lookup must not run")
		return false, nil
	}
}

func assertDenied(t *testing.T, err error) {
	t.Helper()
	if err == nil {
		t.Fatal("expected rejection")
	}
	if !errors.Is(err, fs.ErrPermission) {
		t.Fatalf("not a permission error: %v", err)
	}
	if !strings.Contains(err.Error(), testPipe) {
		t.Fatalf("error does not name the pipe: %v", err)
	}
}

func TestJudgeStep1SameUserAccepts(t *testing.T) {
	if err := JudgeServer(testPipe, ok(true), mustNotCall(t)); err != nil {
		t.Fatal(err)
	}
}

func TestJudgeStep1OtherUserRejects(t *testing.T) {
	assertDenied(t, JudgeServer(testPipe, ok(false), mustNotCall(t)))
}

func TestJudgeStep2AccessDeniedOwnerIsMeAccepts(t *testing.T) {
	if err := JudgeServer(testPipe, fail(syscall.Errno(5)), ok(true)); err != nil {
		t.Fatal(err)
	}
}

func TestJudgeStep2WrappedAccessDenied(t *testing.T) {
	wrapped := &fs.PathError{Op: "OpenProcess", Path: "pid", Err: syscall.Errno(5)}
	if err := JudgeServer(testPipe, fail(wrapped), ok(true)); err != nil {
		t.Fatal(err)
	}
}

func TestJudgeStep2OwnerIsOtherRejects(t *testing.T) {
	assertDenied(t, JudgeServer(testPipe, fail(syscall.Errno(5)), ok(false)))
}

func TestJudgeStep2OwnerLookupFailsRejects(t *testing.T) {
	cause := syscall.Errno(1338)
	err := JudgeServer(testPipe, fail(syscall.Errno(5)), fail(cause))
	assertDenied(t, err)
	if !errors.Is(err, cause) {
		t.Fatalf("cause lost: %v", err)
	}
}

func TestJudgeStep3OtherFailureRejects(t *testing.T) {
	for _, cause := range []error{syscall.Errno(87), syscall.Errno(6), errors.New("boom")} {
		err := JudgeServer(testPipe, fail(cause), mustNotCall(t))
		assertDenied(t, err)
		if !errors.Is(err, cause) {
			t.Fatalf("cause lost: %v", err)
		}
	}
}
