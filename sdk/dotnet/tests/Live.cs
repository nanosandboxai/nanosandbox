using System.Collections.Concurrent;
using System.Diagnostics;
using System.Security.Cryptography;
using System.Text;
using System.Text.Json;
using System.Text.RegularExpressions;
using JsonArray = System.Text.Json.Nodes.JsonArray;
using JsonNode = System.Text.Json.Nodes.JsonNode;
using JsonObject = System.Text.Json.Nodes.JsonObject;

/// <summary>
/// Runs the shared live corpus (sdk/conformance/live/*.json) through the .NET
/// SDK, against a real helper and real sandboxes. The format of a case and the
/// meaning of its steps: sdk/conformance/README.md, "The live corpus".
/// </summary>
internal static class Live {
    public const string Language = "dotnet";
    public const string WhyNot = "a live test: set NANOSB_E2E=1 to run it (docs/ci.md)";
    /// Seconds for a step, and for a create: the first one pulls the image.
    public const int Limit = 60;
    public const int CreateLimit = 180;

    public static readonly string Image = Env("NANOSB_TEST_IMAGE") ?? "library/alpine:latest";

    /// Part of every name the tests give: scripts/sdk/live.py removes what is
    /// left by it.
    public static readonly string Run = Env("NANOSB_LIVE_RUN")
        ?? "cs" + Convert.ToHexString(RandomNumberGenerator.GetBytes(4)).ToLowerInvariant();

    public static string? Env(string name) {
        var value = Environment.GetEnvironmentVariable(name);
        return string.IsNullOrEmpty(value) ? null : value;
    }

    /// Keeps a live test out of the unit run, and says so.
    public static void Only() {
        if (Env("NANOSB_E2E") != "1") {
            Assert.Inconclusive(WhyNot);
        }
    }

    /// The helper to test. One that is asked for and missing is a failure,
    /// never a reason to take another one, to download one or to skip.
    public static string HelperBin() {
        var asked = Env("NANOSB_RUNTIME_BIN");
        if (asked != null && !File.Exists(asked)) {
            throw new Exception($"NANOSB_RUNTIME_BIN={asked}: there is no such helper");
        }
        return ManagedRuntime.findRuntimeBin()
            ?? throw new Exception("no nanosb-runtime: set NANOSB_RUNTIME_BIN or NANOSB_HOME");
    }

    /// Work in a thread of its own: the SDK's calls block.
    public static Task<T> Background<T>(Func<T> work) =>
        Task.Factory.StartNew(work, CancellationToken.None, TaskCreationOptions.LongRunning, TaskScheduler.Default);

    public static T Finish<T>(string what, int seconds, Task<T> task) {
        if (Task.WaitAny(new Task[] { task }, TimeSpan.FromSeconds(seconds)) < 0) {
            throw new TimeoutException($"no end after {seconds} s: {what}");
        }
        return task.GetAwaiter().GetResult();
    }

    /// The result of `work`, or a failure when it takes too long.
    public static T Limited<T>(string what, int seconds, Func<T> work) => Finish(what, seconds, Background(work));

    public static void Limited(string what, int seconds, Action work) =>
        Limited(what, seconds, () => { work(); return true; });

    public static string Tail(string path) {
        try {
            // Another process may still write to it.
            using var file = new FileStream(path, FileMode.Open, FileAccess.Read, FileShare.ReadWrite | FileShare.Delete);
            using var reader = new StreamReader(file);
            return string.Join("\n", reader.ReadToEnd().TrimEnd().Split('\n').TakeLast(40));
        } catch (IOException e) {
            return $"({e.Message})";
        }
    }

    /// What the runtime says about these sandboxes.
    public static string BoxLogs(IEnumerable<string> names) {
        var home = ManagedRuntime.nanosbHome(OperatingSystem.IsWindows(), Environment.GetEnvironmentVariable);
        var said = new StringBuilder();
        foreach (var name in names) {
            foreach (var file in new[] { "state.json", "logs/supervisor.log" }) {
                var path = Path.Combine(home, "sandboxes", name, file);
                if (File.Exists(path)) {
                    said.Append($"\n--- {name}/{file}\n{Tail(path)}");
                }
            }
        }
        return said.ToString();
    }

    /// `Limited`, whose failure shows what the runtime says about `names`.
    public static void WithLogs(IEnumerable<string> names, string what, int seconds, Action work) {
        try {
            Limited(what, seconds, work);
        } catch (Exception e) {
            throw new Exception($"{e.GetType().Name}: {e.Message}{BoxLogs(names)}", e);
        }
    }

    /// Whether a sandbox, volume or snapshot is of this run: exactly its id.
    public static bool OfRun(string name, string run) =>
        name == run || name.StartsWith(run + "-", StringComparison.Ordinal);

    /// Removes every sandbox of `run`, and its snapshots and volumes. Returns
    /// the names of the sandboxes.
    public static List<string> CleanUp(string socket, string run) => Limited("clean up", Limit, () => {
        var client = SandboxClient.connect(socket);
        foreach (var snapshot in client.snapshots()) {
            var of = snapshot.str("sandbox");
            if (OfRun(snapshot.str("id"), run) || OfRun(of, run)) {
                client.sandbox(of).snapshotRemove(snapshot.str("id"));
            }
        }
        var names = client.list(true).Select(s => s.str("name")).Where(n => OfRun(n, run)).ToList();
        foreach (var name in names) {
            var box = client.sandbox(name);
            try { // a running sandbox answers for the volumes
                foreach (var volume in box.volumeList().Select(v => v.str("name")).Where(v => OfRun(v, run))) {
                    box.volumeRemove(volume);
                }
            } catch (NanosbError) {
                // it has ended
            }
            box.remove(true);
        }
        return names;
    });

    /// `work`, then `clean` however that ended. When both fail, both are
    /// reported.
    public static void ThenCleanUp(Action work, Action clean) {
        var problems = new List<string>();
        foreach (var (step, title) in new[] { (work, ""), (clean, "the clean-up failed: ") }) {
            try {
                step();
            } catch (Exception e) {
                problems.Add(title + e.Message);
            }
        }
        if (problems.Count > 0) {
            throw new Exception(string.Join("\n--- ", problems));
        }
    }

    public static void DeleteTree(string dir) {
        try {
            Directory.Delete(dir, true);
        } catch (IOException) {
            // best effort: Windows can hold a file for a moment
        } catch (UnauthorizedAccessException) {
        }
    }

    // JSON ----------------------------------------------------------------

    public static JsonNode Node(JsonValue value) => JsonNode.Parse(value.stringify())!;

    public static JsonValue Value(JsonNode node) => JsonValue.parse(node.ToJsonString());

    public static byte[] Data(JsonNode spec) {
        if (spec.GetValueKind() == JsonValueKind.String) {
            return Encoding.UTF8.GetBytes((string) spec!);
        }
        if (spec["repeat"] is JsonNode unit) {
            return Encoding.UTF8.GetBytes(string.Concat(Enumerable.Repeat((string) unit!, (int) spec["times"]!)));
        }
        var data = new byte[(int) spec["random"]!];
        var x = (uint) spec["seed"]!;
        for (var i = 0; i < data.Length; i++) {
            x = unchecked(x * 1664525 + 1013904223);
            data[i] = (byte) (x >> 24);
        }
        return data;
    }

    public static JsonObject Digest(byte[] data) => new() {
        ["bytes"] = data.Length,
        ["sha256"] = Convert.ToHexString(SHA256.HashData(data)).ToLowerInvariant(),
    };

    public static JsonNode Text(string text, JsonNode? step) =>
        (bool?) step?["digest"] == true ? Digest(Encoding.UTF8.GetBytes(text)) : (JsonNode) text!;

    public static JsonObject Result(long exitCode, string stdout, string stderr, JsonNode? step) => new() {
        ["exit_code"] = exitCode,
        ["stdout"] = Text(stdout, step),
        ["stderr"] = Text(stderr, step),
    };

    public static JsonObject Result(JsonValue answer, JsonNode? step = null) =>
        Result(answer.intVal("exit_code"), answer.str("stdout"), answer.str("stderr"), step);

    /// The least a sandbox needs: one vCPU and 256 MB.
    public static JsonObject Spec(string name) => new() {
        ["image"] = Image, ["name"] = name, ["cpus"] = 1, ["memory_mb"] = 256, ["detached"] = true,
    };

    /// The value with ${name} replaced in every string.
    public static JsonNode? Filled(JsonNode? value, IReadOnlyDictionary<string, string> vars) {
        string Fill(string text) =>
            Regex.Replace(text, @"\$\{(\w+)\}", m => vars.TryGetValue(m.Groups[1].Value, out var v) ? v : m.Value);
        return value switch {
            JsonArray array => new JsonArray(array.Select(item => Filled(item, vars)).ToArray()),
            JsonObject fields => new JsonObject(
                fields.Select(f => KeyValuePair.Create(Fill(f.Key), Filled(f.Value, vars)))),
            null => null,
            _ => value.GetValueKind() == JsonValueKind.String ? Fill((string) value!) : value.DeepClone(),
        };
    }

    // The corpus ------------------------------------------------------------

    private static string Conformance() {
        for (var dir = new DirectoryInfo(AppContext.BaseDirectory); dir != null; dir = dir.Parent) {
            var path = Path.Combine(dir.FullName, "conformance");
            if (Directory.Exists(Path.Combine(path, "live"))) {
                return path;
            }
        }
        throw new Exception($"no sdk/conformance/live above {AppContext.BaseDirectory}");
    }

    private static JsonNode Read(string file) =>
        JsonNode.Parse(File.ReadAllText(Path.Combine(Conformance(), file)))!;

    /// The steps of a case. One that checks nothing is refused.
    public static List<JsonNode> StepsOf(string name, string? folder = null) {
        var file = Path.Combine(folder ?? Path.Combine(Conformance(), "live"), name + ".json");
        var steps = JsonNode.Parse(File.ReadAllText(file))!["steps"]!.AsArray().Select(s => s!).ToList();
        if (steps.Count == 0) {
            throw new Exception($"{name} has no steps");
        }
        var joined = steps.Where(s => (string?) s["op"] == "join").Select(s => (string?) s["of"]).ToHashSet();
        foreach (var step in steps) {
            var expects = step.AsObject().ContainsKey("expect") || step.AsObject().ContainsKey("error");
            if (step["start"] is JsonNode start && expects && !joined.Contains((string?) start)) {
                throw new Exception($"{name}: {start} expects something and is never joined");
            }
        }
        return steps;
    }

    public static List<string> Cases(string? folder = null) {
        folder ??= Path.Combine(Conformance(), "live");
        var names = Directory.GetFiles(folder, "*.json")
            .Select(f => Path.GetFileNameWithoutExtension(f)!).Order(StringComparer.Ordinal).ToList();
        return names.Count > 0 ? names : throw new Exception($"no cases in {folder}");
    }

    /// The steps live-methods.json says this SDK has no method for.
    public static List<string> MissingOps() =>
        Read("live-methods.json")["ops"]!.AsObject()
            .Where(op => op.Value!["missing"]?.AsArray().Any(l => (string?) l == Language) == true)
            .Select(op => op.Key).Order(StringComparer.Ordinal).ToList();

    public static List<string> MissingFor(string name) =>
        StepsOf(name).Select(s => (string) s["op"]!).Distinct()
            .Where(op => op != "join" && !LiveCase.Ops.ContainsKey(op)).Order(StringComparer.Ordinal).ToList();
}

/// <summary>
/// A helper of our own whose output is kept, for the report of a failure
/// (`ManagedRuntime` is tested by E2ETest and FirstUseTest).
/// </summary>
internal sealed class LiveHelper : IDisposable {
    public string Socket { get; }
    private readonly string dir;
    private readonly Process process;
    private readonly StringBuilder said = new();

    public LiveHelper() {
        var binary = Live.HelperBin();
        dir = Directory.CreateTempSubdirectory($"nsb-{Live.Run}-").FullName;
        Socket = Path.Combine(dir, "helper.sock");
        var start = new ProcessStartInfo(binary) { RedirectStandardOutput = true, RedirectStandardError = true };
        foreach (var arg in new[] { "serve", "--socket", Socket }) {
            start.ArgumentList.Add(arg);
        }
        start.Environment.Remove("NANOSB_HELPER_LOG"); // its log comes here
        process = new Process { StartInfo = start };
        process.OutputDataReceived += Keep;
        process.ErrorDataReceived += Keep;
        process.Start();
        process.BeginOutputReadLine();
        process.BeginErrorReadLine();
        var clock = Stopwatch.StartNew();
        while (!File.Exists(Socket)) {
            if (process.WaitForExit(50) || clock.Elapsed.TotalSeconds > 30) {
                var log = Log();
                Dispose();
                throw new Exception($"{binary} serves no socket; it said:\n{log}");
            }
        }
    }

    private void Keep(object sender, DataReceivedEventArgs line) {
        lock (said) {
            said.AppendLine(line.Data);
        }
    }

    public string Log() {
        lock (said) {
            return said.ToString();
        }
    }

    public void Dispose() {
        if (!process.HasExited) {
            process.Kill();
            process.WaitForExit(5000);
        }
        Live.DeleteTree(dir);
    }
}

/// <summary>One run of one case.</summary>
internal sealed class LiveCase {
    private readonly SandboxClient client;
    private readonly string run;
    private readonly List<JsonNode> steps;
    private readonly ConcurrentDictionary<string, string> vars = new();
    private readonly List<string> names = new();
    private readonly Dictionary<string, Task<bool>> tasks = new();
    private readonly ConcurrentDictionary<string, StringBuilder> output = new();
    private readonly StringBuilder console = new();
    private AttachSession? session;

    public LiveCase(SandboxClient client, string name, string run, string folder) {
        this.client = client;
        this.run = run;
        steps = Live.StepsOf(name);
        vars["run"] = run;
        vars["image"] = Live.Image;
        vars["tmp"] = folder;
    }

    public void Run() {
        try {
            for (var i = 0; i < steps.Count; i++) {
                try {
                    Step(steps[i]);
                } catch (Exception e) {
                    var why = e is NanosbError refused ? refused.errorCode + ": " + e.Message : e.Message;
                    throw new Exception($"step {i + 1}, {Cut(steps[i], 600)}:\n{e.GetType().Name}: {why}{Live.BoxLogs(names)}");
                }
            }
        } finally {
            session?.close();
        }
    }

    private static string Cut(JsonNode? node, int length) {
        var options = new JsonSerializerOptions { Encoder = System.Text.Encodings.Web.JavaScriptEncoder.UnsafeRelaxedJsonEscaping };
        var text = node?.ToJsonString(options) ?? "null";
        return text.Length > length ? text[..length] : text;
    }

    private void Step(JsonNode step) {
        var op = Str(step, "op");
        var limit = (int?) step["limit"] ?? (op == "create" ? Live.CreateLimit : Live.Limit);
        if (op == "join") {
            Live.Finish(Str(step, "of"), limit, tasks[Str(step, "of")]);
        } else if (step["start"] is JsonNode name) {
            output[(string) name!] = new StringBuilder();
            tasks[(string) name!] = Live.Background(() => { Check(step); return true; });
        } else {
            Live.Limited(op, limit, () => Check(step));
        }
    }

    private void Check(JsonNode step) {
        for (var i = 0; i < ((int?) step["times"] ?? 1); i++) {
            var now = Live.Filled(step, new Dictionary<string, string>(vars) { ["i"] = i.ToString() })!;
            var error = (string?) now["error"];
            JsonNode? got;
            try {
                got = Ops[Str(now, "op")](this, now);
            } catch (NanosbError e) when (e.errorCode == error) {
                continue;
            }
            if (error != null) {
                throw new Exception($"expected the error {error}, got {Cut(got, 2000)}");
            }
            if (!JsonNode.DeepEquals(got == null ? null : JsonNode.Parse(got.ToJsonString()), now["expect"])) {
                throw new Exception($"expected {Cut(now["expect"], 2000)}\ngot      {Cut(got, 2000)}");
            }
        }
    }

    private static string Str(JsonNode step, string key) => (string) step[key]!;
    private static int Num(JsonNode step, string key) => (int) step[key]!;
    private static bool Yes(JsonNode step, string key) => (bool?) step[key] == true;
    private static TimeSpan Timeout(JsonNode step) => TimeSpan.FromSeconds(Num(step, "timeout"));

    private Sandbox Box(JsonNode step) => client.sandbox(Str(step, "box"));

    private void Collect(JsonNode step, string text) {
        if (step["start"] is JsonNode name) {
            var kept = output[(string) name!];
            lock (kept) {
                kept.Append(text);
            }
        }
    }

    private static JsonArray Strings(IEnumerable<string> items) =>
        new(items.Select(item => (JsonNode?) item).ToArray());

    /// Only this run's: other tests may use the same machine.
    private JsonArray Ours(IEnumerable<JsonValue> items, string key) =>
        Strings(items.Select(i => i.str(key)).Where(id => Live.OfRun(id, run)).Order(StringComparer.Ordinal));

    private static JsonObject Pick(JsonValue answer, params string[] keys) {
        var all = Live.Node(answer);
        return new JsonObject(keys.Select(key => KeyValuePair.Create(key, all[key]?.DeepClone())));
    }

    private static JsonArray Lines(JsonValue answer, JsonNode step) {
        var lines = new JsonArray();
        long last = -1;
        foreach (var line in answer.arr("lines")) {
            if (line.intVal("cursor") <= last) {
                throw new Exception($"cursors that do not rise: {last}, {line.intVal("cursor")}");
            }
            last = line.intVal("cursor");
            if (line.str("data").StartsWith(Str(step, "prefix"))) {
                lines.Add(Pick(line, "source", "data"));
            }
        }
        return lines;
    }

    // Steps -----------------------------------------------------------------

    /// A step that answers nothing.
    private static Func<LiveCase, JsonNode, JsonNode?> Done(Action<LiveCase, JsonNode> call) =>
        (c, s) => { call(c, s); return null; };

    /// Every step this SDK can do. One that is not here must be `missing` for
    /// this language in live-methods.json.
    public static readonly Dictionary<string, Func<LiveCase, JsonNode, JsonNode?>> Ops = new() {
        ["create"] = Done((c, s) => {
            if (!c.names.Contains(Str(s, "box"))) {
                c.names.Add(Str(s, "box"));
            }
            var spec = Live.Spec(Str(s, "box"));
            foreach (var (key, value) in s["spec"]?.AsObject() ?? new JsonObject()) {
                spec[key] = value?.DeepClone();
            }
            c.client.create(Live.Value(spec));
        }),
        ["state"] = (c, s) => c.Box(s).state().str("state"),
        ["get"] = (c, s) => {
            var clock = Stopwatch.StartNew();
            var info = c.client.get(Str(s, "box"));
            while (s["until"] is JsonNode until && info.str("state") != (string) until!
                && clock.Elapsed.TotalSeconds < Live.Limit - 5) {
                Thread.Sleep(50);
                info = c.client.get(Str(s, "box"));
            }
            var got = Pick(info, "name", "state", "labels");
            got["paused"] = info.boolVal("paused");
            return got;
        },
        ["list"] = (c, s) => new JsonObject(c.client.list(true).Where(i => Live.OfRun(i.str("name"), c.run))
            .Select(i => KeyValuePair.Create(i.str("name"), (JsonNode?) i.str("state")))),
        ["start"] = Done((c, s) => c.Box(s).start()),
        ["stop"] = Done((c, s) => c.Box(s).stop(Yes(s, "force"))),
        ["restart"] = Done((c, s) => c.Box(s).restart()),
        ["pause"] = Done((c, s) => c.Box(s).pause()),
        ["resume"] = Done((c, s) => c.Box(s).resume()),
        ["kill_with"] = Done((c, s) => c.Box(s).killWith(Num(s, "signal"))),
        ["wait"] = (c, s) => {
            var res = c.Box(s).wait(Timeout(s));
            return new JsonObject { ["exit_code"] = res.ExitCode, ["state"] = res.State };
        },
        ["wait_until_stopped"] = Done((c, s) => c.Box(s).waitUntilStopped(Timeout(s))),
        ["remove"] = Done((c, s) => c.Box(s).remove(Yes(s, "force"))),

        ["exec"] = (c, s) => Live.Result(
            c.Box(s).exec(Str(s, "command"), s["args"]!.AsArray().Select(a => (string) a!).ToList()), s),
        ["exec_with"] = (c, s) => Live.Result(c.Box(s).execWith(Live.Value(s["request"]!)), s),
        ["shell"] = (c, s) => Live.Result(c.Box(s).shell(Str(s, "script")), s),
        ["exec_stream"] = (c, s) => {
            var got = new Dictionary<string, StringBuilder> { ["stdout"] = new(), ["stderr"] = new() };
            var request = new JsonObject { ["command"] = Str(s, "command"), ["args"] = s["args"]!.DeepClone() };
            var code = c.Box(s).execStream(Live.Value(request), e => {
                if (got.TryGetValue(e.str("event"), out var text)) {
                    text.Append(e.str("data"));
                    c.Collect(s, e.str("data"));
                }
            });
            return Live.Result(code, got["stdout"].ToString(), got["stderr"].ToString(), s);
        },
        ["seen"] = Done((c, s) => {
            var kept = c.output[Str(s, "of")];
            for (var clock = Stopwatch.StartNew(); ; Thread.Sleep(20)) {
                lock (kept) {
                    if (kept.ToString().Contains(Str(s, "text"), StringComparison.Ordinal)) {
                        return;
                    }
                    if (clock.Elapsed.TotalSeconds > Live.Limit - 5) {
                        throw new Exception($"not seen; so far: {kept}");
                    }
                }
            }
        }),

        ["attach"] = Done((c, s) => c.session = c.Box(s).attachSession()),
        ["attach_input"] = Done((c, s) => c.session!.sendInput(Encoding.UTF8.GetBytes(Str(s, "data")))),
        ["attach_resize"] = Done((c, s) => c.session!.resize(Num(s, "cols"), Num(s, "rows"))),
        ["attach_read"] = Done((c, s) => {
            while (!c.console.ToString().Contains(Str(s, "until"), StringComparison.Ordinal)) {
                var e = c.session!.readEvents() ?? throw new Exception($"the console ended: {c.console}");
                c.console.Append(e.str("data"));
            }
        }),
        ["attach_end"] = Done((c, s) => {
            while (c.session!.readEvents() != null) {
                // the rest of the output
            }
        }),

        ["fs_read"] = (c, s) => Live.Digest(c.Box(s).fsRead(Str(s, "path"))),
        ["fs_read_to_string"] = (c, s) => Live.Text(c.Box(s).fsReadToString(Str(s, "path")), s),
        ["fs_write"] = Done((c, s) => {
            var data = Live.Data(s["data"]!);
            var size = (int?) s["pieces"] ?? data.Length;
            for (var at = 0; at < data.Length; at += size) {
                var piece = data[at..Math.Min(at + size, data.Length)];
                c.Box(s).fsWrite(Str(s, "path"), piece, Yes(s, "append") || at > 0);
            }
        }),
        ["fs_write_stream"] = Done((c, s) =>
            c.Box(s).fsWriteStream(Str(s, "path"), Live.Data(s["data"]!), Num(s, "chunk"))),
        ["fs_list"] = (c, s) => new JsonObject(c.Box(s).fsList(Str(s, "path")).Select(e =>
            KeyValuePair.Create(e.str("name"), (JsonNode?) (e.boolVal("is_dir") ? "dir" : e.intVal("size"))))),
        ["fs_stat"] = (c, s) => Pick(c.Box(s).fsStat(Str(s, "path")), "is_dir", "size"),
        ["fs_exists"] = (c, s) => c.Box(s).fsExists(Str(s, "path")),
        ["fs_mkdir"] = Done((c, s) => c.Box(s).fsMkdir(Str(s, "path"), Yes(s, "recursive"))),
        ["fs_remove"] = Done((c, s) => c.Box(s).fsRemove(Str(s, "path"))),
        ["fs_remove_dir"] = Done((c, s) => c.Box(s).fsRemoveDir(Str(s, "path"), Yes(s, "recursive"))),
        ["fs_copy"] = Done((c, s) => c.Box(s).fsCopy(Str(s, "from"), Str(s, "to"))),
        ["fs_rename"] = Done((c, s) => c.Box(s).fsRename(Str(s, "from"), Str(s, "to"))),
        ["fs_copy_from_host"] = Done((c, s) => c.Box(s).fsCopyFromHost(Str(s, "host_path"), Str(s, "path"))),
        ["fs_copy_to_host"] = Done((c, s) => c.Box(s).fsCopyToHost(Str(s, "path"), Str(s, "host_path"))),
        ["host_read"] = (c, s) => File.ReadAllText(Str(s, "path")),
        ["host_write"] = Done((c, s) => File.WriteAllBytes(Str(s, "path"), Live.Data(s["data"]!))),

        ["logs"] = (c, s) => Lines(c.Box(s).logsWith(Num(s, "tail"), -1, null), s),
        ["logs_with"] = (c, s) => {
            var cursor = -1;
            if (s["after"] is JsonNode after) {
                var line = c.Box(s).logsWith(-1, -1, null).arr("lines").First(l => l.str("data") == (string) after!);
                cursor = (int) line.intVal("cursor") + 1;
            }
            return Lines(c.Box(s).logsWith(-1, cursor, (string?) s["source"]), s);
        },
        ["logs_follow"] = (c, s) => {
            var got = new List<string>();
            c.Box(s).logsFollowWith(line => {
                if (line.str("data").StartsWith(Str(s, "prefix"))) {
                    got.Add(line.str("data"));
                    c.Collect(s, line.str("data") + "\n");
                }
            }, -1, -1, null);
            return Strings(got);
        },
        ["metrics"] = (c, s) => Pick(c.Box(s).metrics(), "cpus", "memory_total_bytes"),

        ["volume_create"] = Done((c, s) => {
            var volume = c.Box(s).volumeCreate(Str(s, "volume"), null);
            if (s["save"] is JsonNode name) {
                c.vars[(string) name!] = volume.str("dir");
            }
        }),
        ["volume_list"] = (c, s) => c.Ours(c.Box(s).volumeList(), "name"),
        ["volume_get"] = (c, s) => c.Box(s).volumeGet(Str(s, "volume")).str("name"),
        ["volume_remove"] = Done((c, s) => c.Box(s).volumeRemove(Str(s, "volume"))),
        ["secret_set"] = Done((c, s) => c.Box(s).secretSet(Str(s, "key"), Str(s, "value"))),
        ["secret_list"] = (c, s) => new JsonObject(c.Box(s).secretList().Select(e =>
            KeyValuePair.Create(e.str("key"), (JsonNode?) (e.str("value") ?? "")))),
        ["secret_remove"] = Done((c, s) => c.Box(s).secretRemove(Str(s, "key"))),
        ["snapshot_create"] = (c, s) => c.Box(s).snapshotCreate(Str(s, "snapshot")).str("id"),
        ["snapshots"] = (c, s) => c.Ours(c.client.snapshots(), "id"),
        ["snapshot_restore"] = Done((c, s) => {
            c.names.Add(Str(s, "to"));
            c.Box(s).snapshotRestore(Str(s, "snapshot"), Str(s, "to"));
        }),
        ["snapshot_remove"] = Done((c, s) => c.Box(s).snapshotRemove(Str(s, "snapshot"))),
    };
}
