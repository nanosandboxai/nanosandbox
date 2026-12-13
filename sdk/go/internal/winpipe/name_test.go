package winpipe

import (
	"encoding/json"
	"os"
	"path/filepath"
	"testing"
)

type vector struct {
	Path       string `json:"path"`
	Normalized string `json:"normalized"`
	Pipe       string `json:"pipe"`
}

func loadVectors(t *testing.T) []vector {
	t.Helper()
	data, err := os.ReadFile(filepath.Join("..", "..", "..", "conformance", "windows-endpoint-vectors.json"))
	if err != nil {
		t.Fatalf("read vectors: %v", err)
	}
	var doc struct {
		Vectors []vector `json:"vectors"`
	}
	if err := json.Unmarshal(data, &doc); err != nil {
		t.Fatalf("parse vectors: %v", err)
	}
	if len(doc.Vectors) == 0 {
		t.Fatal("no vectors")
	}
	return doc.Vectors
}

func TestAllEndpointVectors(t *testing.T) {
	for _, v := range loadVectors(t) {
		if !IsAbsolute(v.Path) {
			t.Errorf("%q: vector path must be absolute", v.Path)
		}
		if got := NormalizePath(v.Path, ""); got != v.Normalized {
			t.Errorf("NormalizePath(%q) = %q, want %q", v.Path, got, v.Normalized)
		}
		if got := PipeName(v.Path); got != v.Pipe {
			t.Errorf("PipeName(%q) = %q, want %q", v.Path, got, v.Pipe)
		}
	}
}

func TestReferencePipes(t *testing.T) {
	cases := map[string]string{
		`C:\Users\alice\.nanosandbox\helper.sock`:     `\\.\pipe\nanosb-535010f17aeef87b`,
		`\\?\UNC\fileserver\share\nanosb\helper.sock`: `\\.\pipe\nanosb-c8d731b7e0d01b9d`,
	}
	for path, want := range cases {
		if got := PipeName(path); got != want {
			t.Errorf("PipeName(%q) = %q, want %q", path, got, want)
		}
	}
}

func TestIsAbsolute(t *testing.T) {
	abs := []string{`C:\x`, `c:/x`, `\\server\share\x`, `\\?\C:\x`, `\\.\pipe\x`, `//server/share`}
	rel := []string{`helper.sock`, `.\x`, `\x`, `/x`, `C:x`, `C:`, ``, `1:\x`}
	for _, p := range abs {
		if !IsAbsolute(p) {
			t.Errorf("IsAbsolute(%q) = false", p)
		}
	}
	for _, p := range rel {
		if IsAbsolute(p) {
			t.Errorf("IsAbsolute(%q) = true", p)
		}
	}
}

func TestRelativePathsResolveLikeGetFullPathName(t *testing.T) {
	cwd := `C:\Users\alice\.nanosandbox`
	want := PipeName(`C:\Users\alice\.nanosandbox\helper.sock`)
	for _, p := range []string{`helper.sock`, `.\helper.sock`, `./helper.sock`, `sub\..\helper.sock`, `C:helper.sock`, `c:helper.sock`, `\Users\alice\.nanosandbox\helper.sock`} {
		if got := PipeNameIn(p, cwd); got != want {
			t.Errorf("PipeNameIn(%q, %q) = %q (%q), want %q", p, cwd, got, NormalizePath(p, cwd), want)
		}
	}
	if got, w := NormalizePath(`D:x\y`, cwd), `d:\x\y`; got != w {
		t.Errorf("other drive: %q, want %q", got, w)
	}
	if got, w := NormalizePath(`..\..\x`, cwd), `c:\users\x`; got != w {
		t.Errorf("dotdot: %q, want %q", got, w)
	}
	if got, w := NormalizePath(`x`, `\\server\share\dir`), `\\server\share\dir\x`; got != w {
		t.Errorf("unc cwd: %q, want %q", got, w)
	}
	if got, w := NormalizePath(`\x`, `\\server\share\dir`), `\\server\share\x`; got != w {
		t.Errorf("unc rooted: %q, want %q", got, w)
	}
	// Absolute paths are never collapsed, whatever cwd says.
	if got, w := NormalizePath(`C:\a\..\b`, cwd), `c:\a\..\b`; got != w {
		t.Errorf("absolute: %q, want %q", got, w)
	}
}

func TestLowerFull(t *testing.T) {
	cases := map[string]string{
		"İSTANBUL":   "i\u0307stanbul",
		"ΟΔΟΣ":       "οδος",
		"ΟΔΟΣ\\ΣΑ":   "οδος\\σα",
		"Σ":          "σ",
		"ΣΟΦΟΣ.sock": "σοφοσ.sock",
		"ΣΟΦΟΣ.":     "σοφος.",
		"ΑΣ'":        "ας'",
		"Α'Σ":        "α'ς",
		"ΑΣ\u0301":   "ας\u0301",
		"ΑΣ\u0301Β":  "ασ\u0301β",
		".Σ":         ".σ",
		"ABC Ženská": "abc ženská",
		"\xff":       "\uFFFD",
	}
	for in, want := range cases {
		if got := LowerFull(in); got != want {
			t.Errorf("LowerFull(%q) = %q, want %q", in, got, want)
		}
	}
}
