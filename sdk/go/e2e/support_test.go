package e2e

import (
	"os"
	"path/filepath"
	"slices"
	"strings"
	"testing"
)

// Unit tests of corpus_test.go, the support of the live tests: no helper, no
// sandbox.

func TestOnlyTheExactRunIDIsOurs(t *testing.T) {
	names := []string{"go1", "go1-a", "go1x", "go10-a", "ago1", "go"}
	names = slices.DeleteFunc(names, func(name string) bool { return !ofRun(name, "go1") })
	if want := []string{"go1", "go1-a"}; !slices.Equal(names, want) {
		t.Fatalf("got %v, not %v", names, want)
	}
}

func TestACorpusThatChecksNothingIsRefused(t *testing.T) {
	folder := t.TempDir()
	if _, err := loadCases(folder); err == nil || !strings.Contains(err.Error(), "no cases in") {
		t.Fatalf("no cases: %v", err)
	}
	for steps, why := range map[string]string{
		`[]`: "x has no steps",
		`[{"op": "state", "start": "s", "expect": "running"}]`: "s expects something and is never joined",
	} {
		file := []byte(`{"steps": ` + steps + `}`)
		if err := os.WriteFile(filepath.Join(folder, "x.json"), file, 0o644); err != nil {
			t.Fatal(err)
		}
		if _, err := loadSteps(folder, "x"); err == nil || !strings.Contains(err.Error(), why) {
			t.Fatalf("%s: %v", steps, err)
		}
	}
}
