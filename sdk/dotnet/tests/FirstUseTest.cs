/// <summary>
/// The first use of the SDK on a computer without the runtime: from an empty
/// NANOSB_HOME, `ManagedRuntime` downloads the bundle, checks it, installs it
/// and starts it, and one command runs in a sandbox.
///
/// Opt-in like the other live tests. NANOSB_LIVE_BUNDLE_URL is a web server
/// with `v&lt;version&gt;/nanosandbox-runtime-&lt;os&gt;-&lt;arch&gt;.*` and its
/// `.sha256`, as in a release; scripts/sdk/live.py builds the bundle and serves
/// it.
/// </summary>
[TestClass]
public class FirstUseTest {
    private readonly Dictionary<string, string?> before = new();
    private string? home;

    private void Set(string name, string? value) {
        before.TryAdd(name, Environment.GetEnvironmentVariable(name));
        Environment.SetEnvironmentVariable(name, value);
    }

    [TestCleanup]
    public void Restore() {
        foreach (var (name, value) in before) {
            Environment.SetEnvironmentVariable(name, value);
        }
        if (home != null) {
            Live.DeleteTree(home);
        }
    }

    [TestMethod]
    public void DownloadInstallStartAndRun() {
        Live.Only();
        var image = Live.Image;
        var url = Live.Env("NANOSB_LIVE_BUNDLE_URL");
        Assert.IsNotNull(url, "NANOSB_LIVE_BUNDLE_URL is not set (scripts/sdk/live.py sets it)");
        // Short: the sockets of a sandbox are below it.
        home = Directory.CreateTempSubdirectory("nsb-").FullName;
        foreach (string name in Environment.GetEnvironmentVariables().Keys) {
            if (name.StartsWith("NANOSB_")) {
                Set(name, null);
            }
        }
        Set("NANOSB_HOME", home);
        Set("NANOSB_RUNTIME_URL", url);
        Assert.IsNull(ManagedRuntime.findRuntimeBin(), "this helper would be used, and nothing installed");

        var installed = Path.Combine(home, "bin", ManagedRuntime.runtimeBinName(OperatingSystem.IsWindows()));
        Set("NANOSB_RUNTIME_SHA256", new string('0', 64));
        Exception? refused = null;
        try {
            Live.Limited("a bundle with the wrong sha256", 120, () => ManagedRuntime.start().Dispose());
        } catch (Exception e) {
            refused = e;
        }
        Assert.IsNotNull(refused, "a bundle with the wrong sha256 was accepted");
        Assert.IsFalse(File.Exists(installed), "a bundle with the wrong sha256 was installed");
        Set("NANOSB_RUNTIME_SHA256", null);

        using var rt = Live.Limited("install and start", 120, ManagedRuntime.start);
        try {
            Assert.AreEqual(installed, rt.Proc.StartInfo.FileName);
            var got = Live.Limited("create and exec", Live.CreateLimit, () => {
                var box = SandboxClient.connect(rt.Socket).create(Live.Value(Live.Spec("one")));
                return Live.Result(box.exec("echo", new List<string> { "first" }));
            });
            Assert.AreEqual("""{"exit_code":0,"stdout":"first\n","stderr":""}""", got.ToJsonString());
        } catch (Exception e) {
            Assert.Fail($"{e.Message}{Live.BoxLogs(new[] { "one" })}");
        } finally {
            Live.CleanUp(rt.Socket, "one");
        }
    }
}
