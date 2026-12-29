package nanosandbox;

/**
 * A fluent builder for a volume spec. {@link #build()} returns the object that
 * {@link SandboxClient#volumeCreate(Json)} sends as the request's
 * {@code volume} field.
 */
public final class VolumeBuilder {

    private final Json spec = Json.object();

    /** Starts a builder for a volume with the given name. */
    public VolumeBuilder(String name) {
        spec.set("name", Json.ofString(name));
    }

    /**
     * A shared volume with a disk of {@code quotaBytes} (whole MiB, at least
     * 64): the runtime formats it, and
     * {@link SandboxBuilder#withVolume(String, String)} attaches it by name.
     */
    public static VolumeBuilder shared(String name, long quotaBytes) {
        VolumeBuilder b = new VolumeBuilder(name);
        b.spec.set("quota_bytes", Json.ofNumber(quotaBytes));
        b.spec.set("managed", Json.ofBool(true));
        return b;
    }

    /** Backs the volume with a host folder. */
    public VolumeBuilder withDir(String dir) {
        spec.set("dir", Json.ofString(dir));
        return this;
    }

    /** Returns the built spec object. */
    public Json build() {
        return spec;
    }
}
