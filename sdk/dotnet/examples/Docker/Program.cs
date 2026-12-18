// Docker: create a sandbox with Docker enabled, wait for dockerd, and run
// hello-world inside the microVM.
//
//   dotnet run --project sdk/dotnet/examples/Docker -- [socket]
//
// Endpoint: the first argument, else NANOSB_SOCKET; with neither, the example
// starts its own helper with ManagedRuntime (provisioning it if needed).
// Image: NANOSB_DOCKER_IMAGE (default ghcr.io/nanosandboxai/nanosandbox/claude-docker:5f7d67a).
// Exits 2 when the helper does not advertise the "docker" capability.

using System.Diagnostics;

const string Lang = "dotnet";

string? socket = args.Length > 0 ? args[0] : Environment.GetEnvironmentVariable("NANOSB_SOCKET");
string name = $"example-docker-{Lang}-{Environment.ProcessId}";
ManagedRuntime? rt = null;
SandboxClient? client = null;
int exitCode = 1;
try {
    exitCode = Run();
} catch (Exception e) {
    Console.Error.WriteLine($"error: {e.GetType().Name}: {e.Message}");
} finally {
    Cleanup();
}
if (exitCode == 0) {
    Console.WriteLine("OK");
}
return exitCode;

int Run() {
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
    if (!client.supports("docker")) {
        Console.WriteLine("docker capability not advertised by this helper");
        return 2;
    }

    var docker = JsonValue.makeObject();
    docker.put("enabled", JsonValue.of(true));
    docker.put("data_size_bytes", JsonValue.of(4294967296L));
    var spec = JsonValue.makeObject();
    spec.put("image", JsonValue.of(Env("NANOSB_DOCKER_IMAGE", "ghcr.io/nanosandboxai/nanosandbox/claude-docker:5f7d67a")));
    spec.put("name", JsonValue.of(name));
    spec.put("cpus", JsonValue.of(2L));
    spec.put("memory_mb", JsonValue.of(3072L));
    spec.put("user", JsonValue.of("developer"));
    spec.put("home", JsonValue.of("/home/developer"));
    spec.put("detached", JsonValue.of(true));
    spec.put("docker", docker);
    var box = client.create(spec);
    Console.WriteLine($"created {name} ({box.state().str("state")})");

    var watch = Stopwatch.StartNew();
    while (true) {
        var info = box.exec("docker", new List<string> { "info" });
        long elapsed = (long) watch.Elapsed.TotalSeconds;
        if (info.intVal("exit_code") == 0) {
            Console.WriteLine($"dockerd ready after {elapsed} s");
            break;
        }
        if (elapsed >= 180) {
            throw new InvalidOperationException($"dockerd not ready after 180 s: {info.str("stderr")}");
        }
        Thread.Sleep(3000);
    }

    var output = box.exec("docker", new List<string> { "run", "--rm", "--network", "host", "hello-world" });
    long code = output.intVal("exit_code");
    string stdout = output.str("stdout") ?? "";
    Console.WriteLine($"docker run exit={code}");
    PrintLines(stdout);
    if (code != 0 || !stdout.Contains("Hello from Docker!")) {
        throw new InvalidOperationException($"docker run failed: {output.str("stderr")}");
    }

    box.stop(false);
    Console.WriteLine("stopped");
    box.remove(true);
    Console.WriteLine("removed");
    return 0;
}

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
