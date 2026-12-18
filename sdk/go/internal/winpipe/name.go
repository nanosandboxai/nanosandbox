// Package winpipe is the Windows named-pipe transport of the Go SDK
// (docs/protocol/protocol.md section 2.1).
//
// On Windows an endpoint path (helper.sock, the --socket of nanosb-runtime
// serve, the path printed by nanosb-conformance) names a named pipe instead of
// a Unix socket. This package
//
//   - maps an endpoint path to its pipe name (PipeName; pure Go, every OS),
//   - holds the decision of the server identity check (JudgeServer; pure Go,
//     every OS),
//   - dials the pipe with overlapped I/O and checks that the server runs as
//     the same Windows user before any byte is written (Dial; Windows only),
//   - and serves an endpoint (Listen; Windows only), used by the SDK's own
//     tests for in-process fake helpers.
package winpipe

import (
	"crypto/sha256"
	"encoding/hex"
	"strings"
	"unicode"
)

// PipePrefix starts every nanosandbox pipe name.
const PipePrefix = `\\.\pipe\nanosb-`

// PipeName returns the named pipe `\\.\pipe\nanosb-<h>` for an endpoint
// path: <h> is the first 16 hex characters of the SHA-256 of the UTF-8
// normalised path (spec 2.1 steps 1-5). A relative path is resolved against
// the current directory like GetFullPathNameW.
func PipeName(path string) string {
	return PipeNameIn(path, "")
}

// PipeNameIn is PipeName with a relative path resolved against cwd (a
// Windows path) instead of the process's current directory. An empty cwd
// means the current directory.
func PipeNameIn(path, cwd string) string {
	sum := sha256.Sum256([]byte(NormalizePath(path, cwd)))
	return PipePrefix + hex.EncodeToString(sum[:8])
}

// NormalizePath returns the string whose SHA-256 names the pipe (spec 2.1
// steps 1-4). Absolute paths are used verbatim (no `.`/`..` collapsing); only
// relative paths are resolved, against cwd when it is not empty (an
// emulation of GetFullPathNameW, usable on every OS), else against the
// current directory (GetFullPathNameW itself on Windows).
func NormalizePath(path, cwd string) string {
	s := path
	if !IsAbsolute(s) {
		if cwd != "" {
			s = fullPathIn(s, cwd)
		} else {
			s = fullPath(s)
		}
	}
	s = strings.ReplaceAll(s, "/", `\`)
	if strings.HasPrefix(s, `\\?\UNC\`) {
		s = `\\` + s[len(`\\?\UNC\`):]
	} else if strings.HasPrefix(s, `\\?\`) {
		s = s[len(`\\?\`):]
	}
	return LowerFull(s)
}

// IsAbsolute reports whether a path is absolute in the sense of spec 2.1
// step 1: after reading `/` as `\` it starts with `\\` (UNC, `\\?\`, `\\.\`)
// or with a drive letter, `:` and a separator.
func IsAbsolute(path string) bool {
	s := strings.ReplaceAll(path, "/", `\`)
	if strings.HasPrefix(s, `\\`) {
		return true
	}
	return len(s) >= 3 && isASCIILetter(s[0]) && s[1] == ':' && s[2] == '\\'
}

func isASCIILetter(c byte) bool {
	return (c >= 'a' && c <= 'z') || (c >= 'A' && c <= 'Z')
}

// fullPathIn emulates GetFullPathNameW for a relative path against cwd:
// `\x` takes the root of cwd, `C:x` joins cwd when cwd is on drive C (else
// `C:\x`), anything else joins cwd; `.` and `..` are then collapsed.
func fullPathIn(path, cwd string) string {
	p := strings.ReplaceAll(path, "/", `\`)
	c := strings.ReplaceAll(cwd, "/", `\`)
	var joined string
	switch {
	case strings.HasPrefix(p, `\`):
		joined = rootOf(c) + p
	case len(p) >= 2 && isASCIILetter(p[0]) && p[1] == ':':
		if len(c) >= 2 && c[1] == ':' && strings.EqualFold(c[:1], p[:1]) {
			joined = c + `\` + p[2:]
		} else {
			joined = p[:2] + `\` + p[2:]
		}
	default:
		joined = c + `\` + p
	}
	return cleanWindows(joined)
}

// rootOf returns the drive (`C:`) or UNC share (`\\server\share`) of a
// Windows path, or "" when it has neither.
func rootOf(p string) string {
	if len(p) >= 2 && isASCIILetter(p[0]) && p[1] == ':' {
		return p[:2]
	}
	if strings.HasPrefix(p, `\\`) {
		parts := strings.SplitN(p[2:], `\`, 3)
		if len(parts) >= 2 {
			return `\\` + parts[0] + `\` + parts[1]
		}
		return p
	}
	return ""
}

// cleanWindows collapses `.`, `..` and repeated separators below the root.
func cleanWindows(p string) string {
	root := rootOf(p)
	rest := p[len(root):]
	var out []string
	for _, seg := range strings.Split(rest, `\`) {
		switch seg {
		case "", ".":
		case "..":
			if len(out) > 0 {
				out = out[:len(out)-1]
			}
		default:
			out = append(out, seg)
		}
	}
	return root + `\` + strings.Join(out, `\`)
}

// LowerFull lowercases s with the Unicode default full lowercase mapping,
// like Rust's str::to_lowercase (spec 2.1 step 4). Go's unicode.ToLower maps
// per code point; the two context/length-changing cases are added here:
// U+0130 becomes "i" + U+0307, and a capital sigma becomes final sigma when
// it ends a word (Final_Sigma), else small sigma. Invalid UTF-8 decodes to
// U+FFFD (Rust's to_string_lossy).
func LowerFull(s string) string {
	rs := []rune(s)
	var b strings.Builder
	b.Grow(len(s))
	for i, r := range rs {
		switch r {
		case 0x0130:
			b.WriteString("i\u0307")
		case 0x03A3:
			if isFinalSigma(rs, i) {
				b.WriteRune(0x03C2)
			} else {
				b.WriteRune(0x03C3)
			}
		default:
			b.WriteRune(unicode.ToLower(r))
		}
	}
	return b.String()
}

// isFinalSigma is the Unicode Final_Sigma condition at rs[i]: preceded by a
// cased letter and not followed by one, skipping case-ignorable characters
// on both sides (Rust core::str::map_uppercase_sigma).
func isFinalSigma(rs []rune, i int) bool {
	before := false
	for j := i - 1; j >= 0; j-- {
		if isCaseIgnorable(rs[j]) {
			continue
		}
		before = isCased(rs[j])
		break
	}
	if !before {
		return false
	}
	for j := i + 1; j < len(rs); j++ {
		if isCaseIgnorable(rs[j]) {
			continue
		}
		return !isCased(rs[j])
	}
	return true
}

// isCased is the Unicode Cased property: Lowercase, Uppercase or Lt.
func isCased(r rune) bool {
	return unicode.IsUpper(r) || unicode.IsLower(r) || unicode.IsTitle(r) ||
		unicode.Is(unicode.Other_Lowercase, r) || unicode.Is(unicode.Other_Uppercase, r)
}

// isCaseIgnorable is the Unicode Case_Ignorable property: Mn, Me, Cf, Lm, Sk
// and Word_Break MidLetter, MidNumLet or Single_Quote.
func isCaseIgnorable(r rune) bool {
	switch r {
	// Single_Quote
	case 0x0027,
		// MidNumLet
		0x002E, 0x2018, 0x2019, 0x2024, 0xFE52, 0xFF07, 0xFF0E,
		// MidLetter
		0x003A, 0x00B7, 0x0387, 0x055F, 0x05F4, 0x2027, 0xFE13, 0xFE55, 0xFF1A:
		return true
	}
	return unicode.In(r, unicode.Mn, unicode.Me, unicode.Cf, unicode.Lm, unicode.Sk)
}
