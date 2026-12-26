// client.go — the stateless protocol client. Each call dials and re-negotiates
// a fresh connection (mirroring the Python SDK), so the client holds only the
// endpoint path (a Unix socket, or on Windows the path whose named pipe is
// dialled) and what the helper's handshake advertised.
package nanosandbox

// SandboxClient is a protocol client bound to one helper socket.
type SandboxClient struct {
	Socket string
	Caps   []string
	// Protocol is the version negotiated in hello ("1.0.0" or "1.1.0").
	Protocol string
	// HelperVersion is the helper_version of hello_ok.
	HelperVersion string
}

// Connect dials the helper socket, performs the hello handshake, and returns
// a client.
func Connect(socketPath string) (*SandboxClient, error) {
	conn := NewConn(socketPath)
	err := conn.Open()
	if err != nil {
		return nil, err
	}
	caps := []string{}
	capsVal, ok := conn.Hello.GetArr("capabilities")
	if ok {
		for _, c := range capsVal {
			caps = append(caps, c.AsString())
		}
	}
	helperVersion, _ := conn.Hello.Str("helper_version")
	conn.Close()
	return &SandboxClient{Socket: socketPath, Caps: caps, Protocol: conn.Protocol, HelperVersion: helperVersion}, nil
}

// ProtocolVersion returns the protocol version negotiated in hello ("1.0.0"
// or "1.1.0").
func (c *SandboxClient) ProtocolVersion() string {
	return c.Protocol
}

// Capabilities returns the capabilities advertised by the helper.
func (c *SandboxClient) Capabilities() []string {
	return c.Caps
}

// Supports reports whether the helper advertises the given capability.
func (c *SandboxClient) Supports(cap string) bool {
	for _, x := range c.Caps {
		if x == cap {
			return true
		}
	}
	return false
}

// Call sends a request on a fresh connection and returns the response.
func (c *SandboxClient) Call(msg JsonValue) (JsonValue, error) {
	conn := NewConn(c.Socket)
	err := conn.Open()
	if err != nil {
		return JsonNullValue(), err
	}
	resp, rerr := conn.Call(msg)
	conn.Close()
	return resp, rerr
}

// Ping returns the helper's protocol version.
func (c *SandboxClient) Ping() (string, error) {
	resp, err := c.Call(JsonObjectValue().SetT("type", JsonStringValue("ping")))
	if err != nil {
		return "", err
	}
	v, _ := resp.Str("version")
	return v, nil
}

// List returns the sandbox handles, optionally including stopped ones.
func (c *SandboxClient) List(all bool) ([]JsonValue, error) {
	req := JsonObjectValue()
	req.Set("type", JsonStringValue("list"))
	req.Set("all", JsonBoolValue(all))
	resp, err := c.Call(req)
	if err != nil {
		return nil, err
	}
	arr, _ := resp.GetArr("sandboxes")
	return arr, nil
}

// ListWithLabel lists sandboxes filtered by a label.
func (c *SandboxClient) ListWithLabel(label string, all bool) ([]JsonValue, error) {
	req := JsonObjectValue()
	req.Set("type", JsonStringValue("list"))
	req.Set("all", JsonBoolValue(all))
	req.Set("label", JsonStringValue(label))
	resp, err := c.Call(req)
	if err != nil {
		return nil, err
	}
	arr, _ := resp.GetArr("sandboxes")
	return arr, nil
}

// ListPage returns one paginated page of sandbox handles.
func (c *SandboxClient) ListPage(limit int, cursor, label string) (JsonValue, error) {
	req := JsonObjectValue()
	req.Set("type", JsonStringValue("list"))
	req.Set("all", JsonBoolValue(true))
	if limit > 0 {
		req.Set("limit", JsonIntValue(int64(limit)))
	}
	if cursor != "" {
		req.Set("cursor", JsonStringValue(cursor))
	}
	if label != "" {
		req.Set("label", JsonStringValue(label))
	}
	return c.Call(req)
}

// Snapshots lists all snapshots.
func (c *SandboxClient) Snapshots() ([]JsonValue, error) {
	resp, err := c.Call(JsonObjectValue().SetT("type", JsonStringValue("snapshot_list")))
	if err != nil {
		return nil, err
	}
	arr, _ := resp.GetArr("snapshots")
	return arr, nil
}

// The volume calls below send no sandbox name: the helper answers from the
// host's volumes, and no sandbox has to run.

// VolumeCreate creates a volume of the host from a spec (VolumeBuilder.Build).
func (c *SandboxClient) VolumeCreate(spec JsonValue) (JsonValue, error) {
	req := JsonObjectValue()
	req.Set("type", JsonStringValue("volume_create"))
	req.Set("volume", spec)
	return c.Call(req)
}

// VolumeList lists the volumes of the host.
func (c *SandboxClient) VolumeList() ([]JsonValue, error) {
	resp, err := c.Call(JsonObjectValue().SetT("type", JsonStringValue("volume_list")))
	if err != nil {
		return nil, err
	}
	vols, _ := resp.GetArr("volumes")
	return vols, nil
}

// VolumeGet fetches the info of one volume of the host.
func (c *SandboxClient) VolumeGet(volume string) (JsonValue, error) {
	return c.Call(volumeRequest("volume_get", volume))
}

// VolumeRemove removes a volume of the host.
func (c *SandboxClient) VolumeRemove(volume string) error {
	_, err := c.Call(volumeRequest("volume_remove", volume))
	return err
}

// VolumeCheckpoint saves the present content of a shared volume as a version.
func (c *SandboxClient) VolumeCheckpoint(volume string) (JsonValue, error) {
	return c.Call(volumeRequest("volume_checkpoint", volume))
}

// VolumeCheckpoints lists the saved versions of a shared volume, newest first.
func (c *SandboxClient) VolumeCheckpoints(volume string) ([]JsonValue, error) {
	resp, err := c.Call(volumeRequest("volume_checkpoints", volume))
	if err != nil {
		return nil, err
	}
	checkpoints, _ := resp.GetArr("checkpoints")
	return checkpoints, nil
}

// VolumeRestore puts a shared volume back to a saved version. Its present
// content is saved first. It fails with invalid_state while a sandbox uses the
// volume.
func (c *SandboxClient) VolumeRestore(volume, checkpoint string) (JsonValue, error) {
	req := volumeRequest("volume_restore", volume)
	req.Set("checkpoint", JsonStringValue(checkpoint))
	return c.Call(req)
}

// VolumeCopy copies a shared volume to a new one.
func (c *SandboxClient) VolumeCopy(volume, newName string) (JsonValue, error) {
	req := volumeRequest("volume_copy", volume)
	req.Set("new_name", JsonStringValue(newName))
	return c.Call(req)
}

func volumeRequest(verb, volume string) JsonValue {
	req := JsonObjectValue()
	req.Set("type", JsonStringValue(verb))
	req.Set("volume", JsonStringValue(volume))
	return req
}

// Get fetches a sandbox's info by name.
func (c *SandboxClient) Get(name string) (JsonValue, error) {
	req := JsonObjectValue()
	req.Set("type", JsonStringValue("get"))
	req.Set("name", JsonStringValue(name))
	return c.Call(req)
}

// Create creates a sandbox from a spec and returns a handle.
func (c *SandboxClient) Create(spec JsonValue) (*Sandbox, error) {
	req := JsonObjectValue()
	req.Set("type", JsonStringValue("create"))
	req.Set("spec", spec)
	_, err := c.Call(req)
	if err != nil {
		return nil, err
	}
	name, _ := spec.Str("name")
	return &Sandbox{Client: c, Name: name}, nil
}

// CreateWith creates a sandbox from a builder.
func (c *SandboxClient) CreateWith(builder *SandboxBuilder) (*Sandbox, error) {
	spec := builder.Build()
	name, ok := spec.Str("name")
	if !ok || name == "" {
		return nil, &NanosbError{Code: "internal", Message: "spec.name is required to create"}
	}
	return c.Create(spec)
}

// Sandbox returns a handle bound to the named sandbox.
func (c *SandboxClient) Sandbox(name string) *Sandbox {
	return &Sandbox{Client: c, Name: name}
}