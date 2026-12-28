using System;
using System.IO;
using System.IO.Pipes;
using System.Net.Sockets;
using System.Runtime.Versioning;
using System.Threading;

/// <summary>
/// The server side of a helper endpoint for in-process fake helpers: a Unix
/// socket, or on Windows the named pipe of the endpoint path plus the empty
/// endpoint file (docs/protocol/protocol.md §2.1). The pipe gets the default
/// security descriptor; the client's identity check step 1 passes because
/// the server is this very process.
/// </summary>
abstract class TestEndpoint : IDisposable {
    protected readonly CancellationTokenSource cts = new CancellationTokenSource();
    public String Path { get; protected set; } = "";

    /// <summary>A fresh endpoint path in the temp directory (short enough for sun_path).</summary>
    public static String TempEndpointPath() {
        return System.IO.Path.Combine(System.IO.Path.GetTempPath(), "nsb-" + Guid.NewGuid().ToString("N") + ".sock");
    }

    public static TestEndpoint Listen(String path) {
        if (OperatingSystem.IsWindows()) {
            return new PipeEndpoint(path);
        }
        return new UnixEndpoint(path);
    }

    /// <summary>Wait for the next client; throws once disposed.</summary>
    public abstract Stream Accept();

    public virtual void Dispose() {
        try { cts.Cancel(); } catch { }
        try { File.Delete(Path); } catch { }
    }
}

sealed class UnixEndpoint : TestEndpoint {
    private readonly Socket listener;

    public UnixEndpoint(String path) {
        Path = path;
        listener = new Socket(AddressFamily.Unix, SocketType.Stream, ProtocolType.Unspecified);
        listener.Bind(new UnixDomainSocketEndPoint(path));
        listener.Listen(16);
    }

    public override Stream Accept() {
        Socket conn = listener.AcceptAsync(cts.Token).AsTask().GetAwaiter().GetResult();
        return new NetworkStream(conn, true);
    }

    public override void Dispose() {
        base.Dispose();
        try { listener.Close(); } catch { }
    }
}

[SupportedOSPlatform("windows")]
sealed class PipeEndpoint : TestEndpoint {
    private readonly String pipe;
    private readonly object gate = new object();
    private NamedPipeServerStream? pending;

    public PipeEndpoint(String path) {
        Path = path;
        pipe = WindowsPipe.shortPipeName(path);
        // The pipe first, then the endpoint file that says it is live.
        pending = Create();
        File.WriteAllBytes(path, new byte[0]);
    }

    /// An answer waits here until somebody reads it, as in the helper's pipe
    /// (PIPE_BUFFER in crates/platform/src/local_windows.rs). Without a size the
    /// server's write waits for the reader: for ever, when that one is still writing.
    private const int OutBuffer = 64 * 1024;
    /// Less than a frame of input, so that a large one is still being sent when the
    /// server hangs up.
    private const int InBuffer = 4 * 1024;

    private NamedPipeServerStream Create() {
        return new NamedPipeServerStream(
            pipe,
            PipeDirection.InOut,
            NamedPipeServerStream.MaxAllowedServerInstances,
            PipeTransmissionMode.Byte,
            PipeOptions.Asynchronous,
            InBuffer,
            OutBuffer);
    }

    public override Stream Accept() {
        while (true) {
            NamedPipeServerStream? server;
            lock (gate) {
                server = pending;
            }
            if (server == null) {
                throw new ObjectDisposedException(nameof(PipeEndpoint));
            }
            try {
                server.WaitForConnectionAsync(cts.Token).GetAwaiter().GetResult();
            } catch (IOException) when (!cts.IsCancellationRequested) {
                // A client came and went before the connect completed
                // (ERROR_NO_DATA): replace the instance and keep listening.
                lock (gate) {
                    if (pending == null) {
                        throw new ObjectDisposedException(nameof(PipeEndpoint));
                    }
                    server.Dispose();
                    pending = Create();
                }
                continue;
            }
            return HandOut(server);
        }
    }

    private Stream HandOut(NamedPipeServerStream server) {
        lock (gate) {
            if (pending == null) {
                server.Dispose();
                throw new ObjectDisposedException(nameof(PipeEndpoint));
            }
            // The next instance exists before this one is handed out, so a
            // client never finds the name without a listener.
            pending = Create();
        }
        return server;
    }

    public override void Dispose() {
        base.Dispose();
        NamedPipeServerStream? p;
        lock (gate) {
            p = pending;
            pending = null;
        }
        try { p?.Dispose(); } catch { }
    }
}
