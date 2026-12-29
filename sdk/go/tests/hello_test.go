// hello_test.go — the hello handshake (protocol 1.0.0..1.1.0), the endpoint
// dial on every OS, and an optional check against a live helper
// (NANOSB_HELPER_SOCKET).
package tests

import (
	"errors"
	"io/fs"
	"os"
	"strings"
	"testing"

	"github.com/nanosandboxai/nanosandbox/sdk/go/nanosandbox"
)

func TestHelloOffersProtocolRange(t *testing.T) {
	withHelper(t, func(h *FakeHelper) {
		if _, err := nanosandbox.Connect(h.Path); err != nil {
			t.Fatalf("connect: %v", err)
		}
		h.Mu.Lock()
		first := h.Requests[0]
		h.Mu.Unlock()
		hello := nanosandbox.JsonParseOr(first)
		for key, want := range map[string]string{
			"type":         "hello",
			"client":       nanosandbox.CLIENT_NAME,
			"protocol_min": "1.0.0",
			"protocol_max": "1.1.0",
		} {
			if got, _ := hello.Str(key); got != want {
				t.Errorf("hello.%s = %q, want %q (%s)", key, got, want, first)
			}
		}
		if v, _ := hello.Str("sdk_version"); v == "" {
			t.Errorf("hello without sdk_version: %s", first)
		}
	})
}

func TestHelloAsksForUnknownCapabilitiesAndToleratesThem(t *testing.T) {
	withHelper(t, func(h *FakeHelper) {
		h.Capabilities = []string{"lifecycle", "shared_volumes", "from_the_future"}
		client, err := nanosandbox.Connect(h.Path)
		if err != nil {
			t.Fatalf("connect: %v", err)
		}
		h.Mu.Lock()
		first := h.Requests[0]
		h.Mu.Unlock()
		hello := nanosandbox.JsonParseOr(first)
		if accept, _ := hello.Bool("accept_unknown_capabilities"); !accept {
			t.Errorf("hello without accept_unknown_capabilities: %s", first)
		}
		if !client.Supports("shared_volumes") || !client.Supports("from_the_future") {
			t.Errorf("capabilities %v", client.Capabilities())
		}
	})
}

func TestHelloAcceptsBothProtocolVersions(t *testing.T) {
	for _, proto := range []string{"1.0.0", "1.1.0"} {
		withHelper(t, func(h *FakeHelper) {
			h.Protocol = proto
			client, err := nanosandbox.Connect(h.Path)
			if err != nil {
				t.Fatalf("connect with %s: %v", proto, err)
			}
			if client.ProtocolVersion() != proto || client.Protocol != proto {
				t.Fatalf("negotiated %q, want %q", client.ProtocolVersion(), proto)
			}
			if client.HelperVersion != "test" {
				t.Fatalf("helper version %q", client.HelperVersion)
			}
		})
	}
}

func TestHelloRejectsOtherProtocolVersions(t *testing.T) {
	for _, proto := range []string{"0.9.0", "1.2.0", "2.0.0", ""} {
		withHelper(t, func(h *FakeHelper) {
			h.Protocol = proto
			_, err := nanosandbox.Connect(h.Path)
			ne, ok := errors.AsType[*nanosandbox.NanosbError](err)
			if !ok || ne.Code != "incompatible_version" {
				t.Fatalf("protocol %q: want incompatible_version, got %v", proto, err)
			}
		})
	}
}

func TestSupportedProtocol(t *testing.T) {
	if !nanosandbox.SupportedProtocol("1.0.0") || !nanosandbox.SupportedProtocol("1.1.0") {
		t.Fatal("1.0.0 and 1.1.0 must be supported")
	}
	if nanosandbox.SupportedProtocol("1.2.0") || nanosandbox.PROTOCOL_VERSION != "1.1.0" {
		t.Fatal("unexpected protocol support")
	}
}

func TestDialMissingEndpointIsNotExist(t *testing.T) {
	// A short path: a long one fails the Unix SUN_LEN limit before ENOENT.
	path := nextHelperPath()
	_, err := nanosandbox.Dial(path)
	if !errors.Is(err, fs.ErrNotExist) {
		t.Fatalf("Dial: want fs.ErrNotExist, got %v", err)
	}
	_, err = nanosandbox.Connect(path)
	if !errors.Is(err, fs.ErrNotExist) {
		t.Fatalf("Connect: want fs.ErrNotExist, got %v", err)
	}
}

func TestWindowsPipeNameOnEveryOS(t *testing.T) {
	got := nanosandbox.WindowsPipeName(`\\?\UNC\fileserver\share\nanosb\helper.sock`)
	if got != `\\.\pipe\nanosb-c8d731b7e0d01b9d` {
		t.Fatalf("pipe %q", got)
	}
}

// TestLiveHelper connects to a running helper (nanosb-runtime serve, or the
// nanosb-conformance harness) at NANOSB_HELPER_SOCKET: hello_ok must answer
// NANOSB_HELPER_PROTOCOL (default 1.1.0; the conformance harness answers
// 1.0.0), advertise lifecycle, and list (all=false; the harness scenario
// lifecycle_list.json scripts exactly that request) must work.
func TestLiveHelper(t *testing.T) {
	path := os.Getenv("NANOSB_HELPER_SOCKET")
	if path == "" {
		t.Skip("set NANOSB_HELPER_SOCKET to an endpoint of a running helper")
	}
	want := os.Getenv("NANOSB_HELPER_PROTOCOL")
	if want == "" {
		want = "1.1.0"
	}
	client, err := nanosandbox.Connect(path)
	if err != nil {
		t.Fatalf("connect %s: %v", path, err)
	}
	if p := client.ProtocolVersion(); p != "1.0.0" && p != "1.1.0" {
		t.Fatalf("protocol %q not in {1.0.0, 1.1.0}", p)
	}
	if client.ProtocolVersion() != want {
		t.Fatalf("protocol %q, want %q", client.ProtocolVersion(), want)
	}
	if !client.Supports("lifecycle") {
		t.Fatalf("lifecycle not advertised: %s", strings.Join(client.Capabilities(), ","))
	}
	if _, err := client.List(false); err != nil {
		t.Fatalf("list: %v", err)
	}
}
