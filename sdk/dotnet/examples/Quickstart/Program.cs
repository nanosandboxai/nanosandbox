// Quickstart: create a sandbox, run a command, use the filesystem, read the
// logs, then stop and remove it.
//
//   dotnet run --project sdk/dotnet/examples/Quickstart -- [socket]
//
// Endpoint: the first argument, else NANOSB_SOCKET; with neither, the example
// starts its own helper with ManagedRuntime (provisioning it if needed).
// Image: NANOSB_EXAMPLE_IMAGE (default docker.io/library/alpine:latest).

using System.Text;

const string Lang = "dotnet";

string? socket = args.Length > 0 ? args[0] : Environment.GetEnvironmentVariable("NANOSB_SOCKET");
string name = $"example-{Lang}-{Environment.ProcessId}";
ManagedRuntime? rt = null;
SandboxClient? client = null;
int exitCode = 1;
try {
    if (!string.IsNullOrEmpty(socket)) {
        Console.WriteLine($"mode: connect {socket}");
    } else {
        rt = ManagedRuntime.start();
        socket = rt.Socket;
        Console.WriteLine($"mode: managed {socket}");
    }
    client = SandboxClient.connect(socket);
    // SandboxClient does not expose the negotiated protocol; a Conn carries it.
    var hello = new Conn(socket);
    try {
        Console.WriteLine($"protocol: {hello.protocol()}");
    } finally {
        hello.close();
    }
    Console.WriteLine($"capabilities: {string.Join(",", client.capabilities())}");

    var spec = JsonValue.makeObject();
    spec.put("image", JsonValue.of(Env("NANOSB_EXAMPLE_IMAGE", "docker.io/library/alpine:latest")));
    spec.put("name", JsonValue.of(name));
    spec.put("cpus", JsonValue.of(1L));
    spec.put("memory_mb", JsonValue.of(512L));
    spec.put("detached", JsonValue.of(true));
    var box = client.create(spec);
    Console.WriteLine($"created {name} ({box.state().str("state")})");

    var output = box.exec("sh", new List<string> { "-c", $"echo hello from {Lang} SDK; uname -sm" });
    Console.WriteLine($"exec exit={output.intVal("exit_code")}");
    PrintLines(output.str("stdout"));

    string content = $"written by the {Lang} SDK\n";
    box.fsWrite("/tmp/example.txt", Encoding.UTF8.GetBytes(content), false);
    string back = box.fsReadToString("/tmp/example.txt") ?? "";
    Console.WriteLine($"fs read: {back.Trim()}");
    if (back != content) {
        throw new InvalidOperationException($"fs read mismatch: {back}");
    }

    var lines = box.logsWith(5, -1, null!).arr("lines") ?? new List<JsonValue>();
    Console.WriteLine($"logs: {lines.Count} lines");
    foreach (var line in lines) {
        Console.WriteLine($"  | {(line.str("data") ?? "").TrimEnd()}");
    }

    box.stop(false);
    Console.WriteLine("stopped");
    box.remove(true);
    Console.WriteLine("removed");
    exitCode = 0;
} catch (Exception e) {
    Console.Error.WriteLine($"error: {e.GetType().Name}: {e.Message}");
} finally {
    Cleanup();
}
if (exitCode == 0) {
    Console.WriteLine("OK");
}
return exitCode;

// Removes the sandbox if it still exists, then stops the managed helper.
void Cleanup() {
    if (client != null) {
        try {
            client.get(name);
            client.sandbox(name).remove(true);
        } catch (NanosbError e) when (e.isNotFound()) {
            // already gone
        } catch (Exception e) {
            Console.Error.WriteLine($"cleanup: {e.Message}");
        }
    }
    rt?.Dispose();
}

static void PrintLines(string? text) {
    if (string.IsNullOrEmpty(text)) {
        return;
    }
    foreach (var l in text.TrimEnd('\r', '\n').Split('\n')) {
        Console.WriteLine($"  | {l.TrimEnd('\r')}");
    }
}

static string Env(string key, string def) {
    var v = Environment.GetEnvironmentVariable(key);
    return string.IsNullOrEmpty(v) ? def : v;
}
