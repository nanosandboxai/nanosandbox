package nanosandbox;

import java.io.IOException;
import java.util.ArrayList;
import java.util.List;

/**
 * A stateless protocol client bound to one helper socket. Each call dials and
 * re-negotiates a fresh connection (mirroring the Python and Go SDKs), so the
 * client holds only the socket path and the capabilities advertised by the
 * helper's handshake.
 */
public final class SandboxClient {

    private final String socket;
    private final List<String> caps;
    private final String protocol;
    private final String helperVersion;

    private SandboxClient(String socket, List<String> caps, String protocol, String helperVersion) {
        this.socket = socket;
        this.caps = caps;
        this.protocol = protocol;
        this.helperVersion = helperVersion;
    }

    /**
     * Dials the helper socket, performs the hello handshake, and returns a
     * client bound to it.
     */
    public static SandboxClient connect(String socketPath) throws IOException, NanosbError {
        try (Connection conn = new Connection(socketPath)) {
            conn.open();
            return new SandboxClient(socketPath, conn.capabilities(), conn.protocol(),
                    conn.hello().getStr("helper_version"));
        }
    }

    /** Returns the capabilities advertised by the helper. */
    public List<String> capabilities() {
        return caps;
    }

    /**
     * Returns the protocol version negotiated in {@code hello} ({@code 1.0.0}
     * or {@code 1.1.0}; {@code docker}/{@code docker_bridge} need {@code 1.1.0}).
     */
    public String protocolVersion() {
        return protocol;
    }

    /** Returns the helper's version from {@code hello_ok} (informational; may be null). */
    public String helperVersion() {
        return helperVersion;
    }

    /** Reports whether the helper advertises the given capability. */
    public boolean supports(String cap) {
        return caps.contains(cap);
    }

    /** Sends a request on a fresh connection and returns the response. */
    public Json call(Json msg) throws IOException, NanosbError {
        try (Connection conn = new Connection(socket)) {
            conn.open();
            return conn.call(msg);
        }
    }

    /** Returns the helper's protocol version. */
    public String ping() throws IOException, NanosbError {
        Json req = Json.object();
        req.set("type", Json.ofString("ping"));
        String v = call(req).getStr("version");
        return v == null ? "" : v;
    }

    /** Lists sandbox handles, optionally including stopped ones. */
    public List<Json> list(boolean all) throws IOException, NanosbError {
        Json req = Json.object();
        req.set("type", Json.ofString("list"));
        req.set("all", Json.ofBool(all));
        return call(req).getArr("sandboxes");
    }

    /** Lists all snapshots. */
    public List<Json> snapshots() throws IOException, NanosbError {
        Json req = Json.object();
        req.set("type", Json.ofString("snapshot_list"));
        return call(req).getArr("snapshots");
    }

    // ---- volumes of the host (requests without a sandbox name) ------------

    /** Creates a volume on the host from a {@link VolumeBuilder} spec. */
    public Json volumeCreate(Json volume) throws IOException, NanosbError {
        Json req = Json.object();
        req.set("type", Json.ofString("volume_create"));
        req.set("volume", volume);
        return call(req);
    }

    /** Lists the host's volumes. */
    public List<Json> volumeList() throws IOException, NanosbError {
        Json req = Json.object();
        req.set("type", Json.ofString("volume_list"));
        return call(req).getArr("volumes");
    }

    /** Fetches one host volume's info. */
    public Json volumeGet(String volume) throws IOException, NanosbError {
        return call(volumeRequest("volume_get", volume));
    }

    /** Removes a host volume ({@code invalid_state} while a sandbox uses it). */
    public void volumeRemove(String volume) throws IOException, NanosbError {
        call(volumeRequest("volume_remove", volume));
    }

    /**
     * Saves the present content of a shared volume as a version. A sandbox
     * that uses it goes on; where the host cannot clone files it must be
     * stopped first ({@code invalid_state}).
     */
    public Json volumeCheckpoint(String volume) throws IOException, NanosbError {
        return call(volumeRequest("volume_checkpoint", volume));
    }

    /** Lists the saved versions of a shared volume, newest first. */
    public List<Json> volumeCheckpoints(String volume) throws IOException, NanosbError {
        return call(volumeRequest("volume_checkpoints", volume)).getArr("checkpoints");
    }

    /**
     * Makes a saved version the content of a shared volume that no sandbox
     * uses. What it holds now is saved as a version first.
     */
    public Json volumeRestore(String volume, String checkpoint) throws IOException, NanosbError {
        Json req = volumeRequest("volume_restore", volume);
        req.set("checkpoint", Json.ofString(checkpoint));
        return call(req);
    }

    /**
     * Makes the shared volume {@code newName} with the present content of
     * {@code volume}. Later changes to one do not reach the other.
     */
    public Json volumeCopy(String volume, String newName) throws IOException, NanosbError {
        Json req = volumeRequest("volume_copy", volume);
        req.set("new_name", Json.ofString(newName));
        return call(req);
    }

    private static Json volumeRequest(String type, String volume) {
        Json req = Json.object();
        req.set("type", Json.ofString(type));
        req.set("volume", Json.ofString(volume));
        return req;
    }

    /** Fetches a sandbox's info by name. */
    public Json get(String name) throws IOException, NanosbError {
        Json req = Json.object();
        req.set("type", Json.ofString("get"));
        req.set("name", Json.ofString(name));
        return call(req);
    }

    /** Creates a sandbox from a spec and returns a handle. */
    public Sandbox create(Json spec) throws IOException, NanosbError {
        Json req = Json.object();
        req.set("type", Json.ofString("create"));
        req.set("spec", spec);
        call(req);
        String name = spec.getStr("name");
        return new Sandbox(this, name == null ? "" : name);
    }

    /** Creates a sandbox from a builder. */
    public Sandbox createWith(SandboxBuilder builder) throws IOException, NanosbError {
        Json spec = builder.build();
        String name = spec.getStr("name");
        if (name == null || name.isEmpty()) {
            throw new NanosbError("internal", "spec.name is required to create");
        }
        return create(spec);
    }

    /** Returns a handle bound to the named sandbox. */
    public Sandbox sandbox(String name) {
        return new Sandbox(this, name);
    }

    /** Returns the socket path this client is bound to. */
    public String socket() {
        return socket;
    }

    /** Returns a copy of the advertised capabilities. */
    public List<String> capsCopy() {
        return new ArrayList<>(caps);
    }
}