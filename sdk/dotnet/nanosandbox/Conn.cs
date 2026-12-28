// Conn.cs — NanosbError and the NDJSON connection to a helper endpoint.
//
// One `Conn` dials the helper endpoint (a Unix socket, or on Windows the named
// pipe of that path — docs/protocol/protocol.md §2.1), performs the `hello`
// handshake, and speaks NDJSON: each request is one compact JSON line, each
// response is one line. `call` raises `NanosbError` for `error` frames; `recv`
// returns the raw frame so drivers can observe error frames without aborting.

using System.IO;
using System.Net.Sockets;
using System.Text;
using System.Threading;
using System;

/// A structured error returned by the helper.
public class NanosbError : Exception {
    public String errorCode;
    public String message;

    public NanosbError(String code, String message) : base(message) {
        this.errorCode = code;
        this.message = message;
    }

    public bool isNotFound() {
        return errorCode == "not_found";
    }
}

/// One negotiated connection (dial -> hello -> request -> response).
public class Conn {
    /// The oldest protocol version this client speaks (sent as `protocol_min`).
    public static String PROTOCOL_VERSION = "1.0.0";
    /// The newest protocol version this client speaks (sent as `protocol_max`).
    public static String PROTOCOL_MAX = "1.1.0";
    /// Every version the helper may answer in `hello_ok.protocol`.
    public static readonly String[] SUPPORTED_PROTOCOLS = { "1.0.0", "1.1.0" };
    public static String CLIENT_NAME = "nanosandbox-dotnet";

    private Stream stream;
    private int readTimeoutMs;
    private UTF8Encoding utf8;
    private byte[] readBuf;
    private int readPos;
    public JsonValue hello;

    public Conn(String path) {
        this.utf8 = new UTF8Encoding();
        this.readBuf = new byte[0];
        this.readPos = 0;
        this.readTimeoutMs = 0;
        this.stream = dial(path);
        try {
            this.hello = handshake();
        } catch {
            close();
            throw;
        }
    }

    /// Open a byte stream to the helper endpoint at `path`: a Unix socket, or
    /// on Windows the named pipe of that path after the server identity check
    /// (`WindowsPipe.connect`). A missing endpoint throws `SocketException`
    /// (AddressNotAvailable) on every OS.
    public static Stream dial(String path) {
        if (OperatingSystem.IsWindows()) {
            return WindowsPipe.connect(path);
        }
        Socket socket = new Socket(AddressFamily.Unix, SocketType.Stream, ProtocolType.Unspecified);
        try {
            socket.Connect(new UnixDomainSocketEndPoint(path));
        } catch {
            socket.Close();
            throw;
        }
        return new NetworkStream(socket, true);
    }

    private JsonValue handshake() {
        JsonValue req = JsonValue.makeObject();
        req.put("type", JsonValue.of("hello"));
        req.put("client", JsonValue.of(CLIENT_NAME));
        req.put("sdk_version", JsonValue.of(PROTOCOL_VERSION));
        req.put("protocol_min", JsonValue.of(PROTOCOL_VERSION));
        req.put("protocol_max", JsonValue.of(PROTOCOL_MAX));
        req.put("accept_unknown_capabilities", JsonValue.of(true));
        send(req);
        JsonValue resp = recv();
        if (!resp.str("type").Equals("hello_ok")) {
            throw new NanosbError(resp.str("code"), resp.str("message"));
        }
        if (!isSupportedProtocol(resp.str("protocol"))) {
            throw new NanosbError(
                "incompatible_version",
                "helper speaks " + resp.str("protocol") + ", client needs " + PROTOCOL_VERSION + ".." + PROTOCOL_MAX
            );
        }
        return resp;
    }

    /// Whether `version` (a `hello_ok.protocol`) is one this client speaks.
    public static bool isSupportedProtocol(String version) {
        return Array.IndexOf(SUPPORTED_PROTOCOLS, version) >= 0;
    }

    /// The negotiated protocol version (`hello_ok.protocol`).
    public String protocol() {
        return hello.str("protocol");
    }

    public void send(JsonValue message) {
        String line = message.stringify() + "\n";
        byte[] bytes = utf8.GetBytes(line);
        try {
            stream.Write(bytes, 0, bytes.Length);
            stream.Flush();
        } catch (IOException e) when (e.InnerException is SocketException se) {
            // Keep the Unix-socket surface: callers saw SocketException before.
            throw se;
        }
    }

    /// Read one response frame without raising on `error` frames.
    public JsonValue recv() {
        String line = readLine();
        if (line == null || line.Length == 0) {
            throw new NanosbError("transport", "connection closed");
        }
        return JsonValue.parse(line);
    }

    /// `recv`, given up when nothing comes within `millis`.
    internal JsonValue recvWithin(int millis) {
        int before = readTimeoutMs;
        tryReadTimeout(millis);
        try {
            return recv();
        } finally {
            tryReadTimeout(before);
        }
    }

    /// macOS sets nothing on a socket whose other side is gone; a read of it
    /// ends by itself.
    private void tryReadTimeout(int millis) {
        try {
            setReadTimeout(millis);
        } catch (Exception e) when (e is IOException || e is SocketException) {
        }
    }

    /// Whether a send failed because the other side had hung up. (A pipe says so
    /// with a plain IOException, and has no other limit or reason to fail.)
    internal static bool hungUp(Exception e) {
        if (e is SocketException s) {
            return s.SocketErrorCode is SocketError.Shutdown or SocketError.ConnectionReset
                or SocketError.ConnectionAborted or SocketError.NotConnected;
        }
        return e is IOException;
    }

    /// Send a request and raise `NanosbError` if the response is an error frame.
    public JsonValue call(JsonValue message) {
        send(message);
        return nextFrame();
    }

    /// Read the next frame and raise `NanosbError` if it is an error frame.
    internal JsonValue nextFrame() {
        JsonValue resp = recv();
        if (resp.str("type").Equals("error")) {
            throw new NanosbError(resp.str("code"), resp.str("message"));
        }
        return resp;
    }

    /// Set the receive timeout in milliseconds (0 disables).
    public void setReadTimeout(int millis) {
        readTimeoutMs = millis < 0 ? 0 : millis;
        if (stream is NetworkStream ns) {
            ns.ReadTimeout = readTimeoutMs == 0 ? Timeout.Infinite : readTimeoutMs;
        }
    }

    public UTF8Encoding utf8Codec() {
        return utf8;
    }

    public void close() {
        try {
            stream.Dispose();
        } catch (Exception) {
            // already closed
        }
    }

    // Line framing ------------------------------------------------------

    private String readLine() {
        while (true) {
            int idx = indexOfNewline();
            if (idx >= 0) {
                String line = utf8.GetString(readBuf, readPos, idx - readPos);
                readPos = idx + 1;
                return line;
            }
            compact();
            byte[] chunk = new byte[4096];
            int n;
            try {
                n = readChunk(chunk);
            } catch (Exception e) {
                throw new NanosbError("transport", "read failed: " + e.Message);
            }
            if (n <= 0) {
                if (readBuf.Length == 0) {
                    return null;
                }
                String line = utf8.GetString(readBuf, 0, readBuf.Length);
                readBuf = new byte[0];
                return line;
            }
            byte[] newBuf = new byte[readBuf.Length + n];
            for (int i = 0; i < readBuf.Length; i++) {
                newBuf[i] = readBuf[i];
            }
            for (int i = 0; i < n; i++) {
                newBuf[readBuf.Length + i] = chunk[i];
            }
            readBuf = newBuf;
        }
    }

    /// One read from the stream, honouring the receive timeout. A named pipe
    /// cannot time out a synchronous read, so it reads asynchronously and
    /// cancels the read when the timeout expires.
    private int readChunk(byte[] chunk) {
        if (readTimeoutMs == 0 || stream.CanTimeout) {
            return stream.Read(chunk, 0, chunk.Length);
        }
        using (CancellationTokenSource cts = new CancellationTokenSource(readTimeoutMs)) {
            try {
                return stream.ReadAsync(chunk.AsMemory(0, chunk.Length), cts.Token).AsTask().GetAwaiter().GetResult();
            } catch (OperationCanceledException) {
                throw new TimeoutException("no data within " + readTimeoutMs + " ms");
            }
        }
    }

    private void compact() {
        if (readPos > 0) {
            byte[] rest = new byte[readBuf.Length - readPos];
            for (int i = readPos; i < readBuf.Length; i++) {
                rest[i - readPos] = readBuf[i];
            }
            readBuf = rest;
            readPos = 0;
        }
    }

    private int indexOfNewline() {
        for (int i = readPos; i < readBuf.Length; i++) {
            if (readBuf[i] == (byte) '\n') {
                return i;
            }
        }
        return -1;
    }
}