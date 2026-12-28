package nanosandbox;

import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.net.StandardProtocolFamily;
import java.net.UnixDomainSocketAddress;
import java.nio.ByteBuffer;
import java.nio.channels.SocketChannel;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.List;

/**
 * One negotiated connection to the nanosandbox helper: dial the endpoint,
 * perform the {@code hello} handshake, then exchange NDJSON frames (one JSON
 * object per line). Streaming verbs hold one connection for the duration of
 * the stream; every other call dials a fresh connection.
 *
 * <p>Transport: a Unix stream socket on macOS/Linux. On Windows the same
 * endpoint path names a named pipe (docs/protocol/protocol.md section 2.1,
 * {@link WindowsPipe}): the endpoint file must exist (else the same
 * {@link java.net.SocketException} as a missing Unix socket), and the pipe's
 * server must run as the current user (else an
 * {@link java.nio.file.AccessDeniedException} naming the pipe) before any
 * byte is written.
 */
public final class Connection implements AutoCloseable {

    /** Oldest protocol version this SDK speaks (offered as {@code protocol_min}). */
    public static final String PROTOCOL_MIN = "1.0.0";

    /**
     * Newest protocol version this SDK speaks (offered as {@code protocol_max}).
     * {@code 1.1.0} only lets {@code hello_ok} carry the {@code docker} and
     * {@code docker_bridge} capabilities.
     */
    public static final String PROTOCOL_MAX = "1.1.0";

    /** The newest protocol version this SDK speaks ({@link #PROTOCOL_MAX}). */
    public static final String PROTOCOL_VERSION = PROTOCOL_MAX;

    /** Every protocol version a {@code hello_ok} may answer. */
    public static final List<String> SUPPORTED_PROTOCOLS = List.of("1.0.0", "1.1.0");

    /** Identifies this SDK in the hello handshake. */
    public static final String CLIENT_NAME = "nanosandbox-java";

    /** A byte stream to the helper: a Unix socket or a Windows named pipe. */
    interface Transport {
        /** Reads into {@code dst}; returns the byte count, or -1 at end of stream. */
        int read(ByteBuffer dst) throws IOException;

        /** Writes every remaining byte of {@code src}. */
        void write(ByteBuffer src) throws IOException;

        /** Closes the stream (idempotent). */
        void close();
    }

    private final String path;
    private Transport channel;
    /** The last read's bytes that are not taken yet. */
    private final ByteBuffer chunk = ByteBuffer.allocate(8192).limit(0);
    /** The bytes of the line being read. */
    private final ByteArrayOutputStream lineBuf = new ByteArrayOutputStream();
    private Json hello;
    private boolean closed;

    /** Creates a connection handle for the given endpoint path. */
    public Connection(String path) {
        this.path = path;
    }

    /** Dials the endpoint and performs the hello handshake. */
    public void open() throws IOException, NanosbError {
        open(dial(path));
    }

    /** Performs the hello handshake over an already-open transport (tests). */
    void open(Transport transport) throws IOException, NanosbError {
        channel = transport;
        try {
            hello = handshake();
        } catch (IOException | RuntimeException e) {
            close();
            throw e;
        }
    }

    /**
     * Opens a raw byte stream to the endpoint: a Unix socket, or on Windows
     * the verified named pipe the path maps to.
     */
    static Transport dial(String path) throws IOException {
        if (WindowsPipe.isWindows()) {
            return WindowsPipe.connect(path);
        }
        SocketChannel ch = SocketChannel.open(StandardProtocolFamily.UNIX);
        try {
            ch.connect(UnixDomainSocketAddress.of(path));
        } catch (IOException | RuntimeException e) {
            ch.close();
            throw e;
        }
        return new Transport() {
            @Override
            public int read(ByteBuffer dst) throws IOException {
                return ch.read(dst);
            }

            @Override
            public void write(ByteBuffer src) throws IOException {
                while (src.hasRemaining()) {
                    ch.write(src);
                }
            }

            @Override
            public void close() {
                try {
                    ch.close();
                } catch (IOException ignored) {
                    // closing is best-effort
                }
            }
        };
    }

    private Json handshake() throws IOException, NanosbError {
        Json msg = Json.object();
        msg.set("type", Json.ofString("hello"));
        msg.set("client", Json.ofString(CLIENT_NAME));
        msg.set("sdk_version", Json.ofString(ManagedRuntime.SDK_VERSION));
        msg.set("protocol_min", Json.ofString(PROTOCOL_MIN));
        msg.set("protocol_max", Json.ofString(PROTOCOL_MAX));
        msg.set("accept_unknown_capabilities", Json.ofBool(true));
        send(msg);
        Json resp = recv();
        String rtype = resp.getStr("type");
        if (!"hello_ok".equals(rtype)) {
            String code = resp.getStr("code");
            String message = resp.getStr("message");
            if (code == null || code.isEmpty()) {
                code = "internal";
            }
            if (message == null || message.isEmpty()) {
                message = "bad handshake";
            }
            throw new NanosbError(code, message);
        }
        String proto = resp.getStr("protocol");
        if (!SUPPORTED_PROTOCOLS.contains(proto)) {
            throw new NanosbError(
                    "incompatible_version",
                    "helper speaks " + proto + ", client needs " + PROTOCOL_MIN + ".." + PROTOCOL_MAX);
        }
        return resp;
    }

    /** Writes one JSON frame followed by a newline. */
    public void send(Json msg) throws IOException {
        byte[] bytes = (msg.stringify() + "\n").getBytes(StandardCharsets.UTF_8);
        channel.write(ByteBuffer.wrap(bytes));
    }

    /** Reads and parses the next response frame. */
    public Json recv() throws IOException, NanosbError {
        while (true) {
            while (chunk.hasRemaining()) {
                byte b = chunk.get();
                if (b == '\n') {
                    return parseLine();
                }
                lineBuf.write(b);
            }
            chunk.clear();
            int n;
            try {
                n = channel.read(chunk);
            } finally {
                chunk.flip();
            }
            if (n < 0) {
                return parseLine();
            }
        }
    }

    /**
     * Parses the collected line. It is decoded only here: a read can end in
     * the middle of a character.
     */
    private Json parseLine() throws NanosbError {
        String line = lineBuf.toString(StandardCharsets.UTF_8);
        lineBuf.reset();
        if (line.isEmpty()) {
            throw new NanosbError("transport", "connection closed");
        }
        return Json.parse(line);
    }

    /**
     * Sends a request and returns the response, throwing a {@link NanosbError}
     * for an {@code error} frame.
     */
    public Json call(Json msg) throws IOException, NanosbError {
        send(msg);
        return nextFrame();
    }

    /** Reads the next frame, throwing a {@link NanosbError} for an {@code error} frame. */
    Json nextFrame() throws IOException, NanosbError {
        Json resp = recv();
        if ("error".equals(resp.getStr("type"))) {
            String code = resp.getStr("code");
            String message = resp.getStr("message");
            if (code == null || code.isEmpty()) {
                code = "internal";
            }
            throw new NanosbError(code, message == null ? "" : message);
        }
        return resp;
    }

    /** Returns the hello_ok response from the handshake. */
    public Json hello() {
        return hello;
    }

    /** Returns the protocol version negotiated in the handshake ({@code 1.0.0} or {@code 1.1.0}). */
    public String protocol() {
        return hello == null ? null : hello.getStr("protocol");
    }

    /** Returns the capabilities advertised by the helper's handshake. */
    public List<String> capabilities() {
        List<String> caps = new ArrayList<>();
        if (hello != null) {
            for (Json c : hello.getArr("capabilities")) {
                caps.add(c.asString());
            }
        }
        return caps;
    }

    /** Closes the underlying socket or pipe (idempotent). */
    @Override
    public void close() {
        if (closed) {
            return;
        }
        closed = true;
        if (channel != null) {
            channel.close();
        }
    }
}