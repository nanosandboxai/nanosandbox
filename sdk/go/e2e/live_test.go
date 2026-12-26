package e2e

import (
	"fmt"
	"os"
	"slices"
	"testing"
	"time"

	"github.com/nanosandboxai/nanosandbox/sdk/go/nanosandbox"
)

// TestLiveCorpus runs the shared live corpus, one subtest for each case (see
// corpus_test.go).
//
//	NANOSB_E2E=1 go test ./sdk/go/e2e -count=1 -run TestLiveCorpus -v
//	NANOSB_E2E=1 go test ./sdk/go/e2e -count=1 -run TestLiveCorpus/attach -v
func TestLiveCorpus(t *testing.T) {
	live(t)
	h := startHelper(t)
	run := fmt.Sprintf("go%d", os.Getpid())
	missing := []string{}
	for _, name := range cases(t) {
		if ops := missingFor(t, name); len(ops) > 0 {
			fmt.Fprintf(os.Stderr, "MISSING %s: this SDK has no %v\n", name, ops)
			missing = append(missing, ops...)
			continue
		}
		t.Run(name, func(t *testing.T) {
			steps, folder := stepsOf(t, name), t.TempDir()
			defer func() {
				if _, err := cleanUp(h.socket, run); err != nil {
					t.Errorf("clean up: %v", err)
				}
			}()
			c := &testCase{
				run:    run,
				vars:   map[string]string{"run": run, "image": image(), "tmp": folder},
				tasks:  map[string]chan error{},
				output: map[string]*output{},
			}
			err := limited("connect", 30*time.Second, func() (err error) {
				c.client, err = nanosandbox.Connect(h.socket)
				return err
			})
			if err == nil {
				err = c.all(steps)
			}
			if err != nil {
				t.Errorf("%s: %v\n--- the helper\n%s", name, err, tail(h.log))
			}
		})
	}
	slices.Sort(missing)
	if listed := missingOps(t); !slices.Equal(slices.Compact(missing), listed) {
		t.Errorf("missing: %v, listed in live-methods.json: %v", missing, listed)
	}
	if left, err := cleanUp(h.socket, run); err != nil || len(left) > 0 {
		t.Errorf("left behind: %v (%v)", left, err)
	}
}
