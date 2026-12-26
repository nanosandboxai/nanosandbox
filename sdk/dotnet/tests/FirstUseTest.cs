using System.Diagnostics;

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
    private string? own;

    private void Set(string name, string? value) {
        before.TryAdd(name, Environment.GetEnvironmentVariable(name));
        Environment.SetEnvironmentVariable(name, value);
    }

    [TestCleanup]
    public void Restore() {
        foreach (var (name, value) in before) {
            Environment.SetEnvironmentVariable(name, value);
        }
        if (own != null) {
            Live.DeleteTree(own);
        }
    }

    [TestMethod]
    public void DownloadInstallStartAndRun() {
        Live.Only();
        var url = Live.Env("NANOSB_LIVE_BUNDLE_URL");
        Assert.IsNotNull(url, "NANOSB_LIVE_BUNDLE_URL is not set (scripts/sdk/live.py sets it)");
        var run = Live.Run;
        // Short: the sockets of a sandbox are below it. live.py gives one that
        // it finds again if this program is killed, and removes it.
        var given = Live.Env("NANOSB_LIVE_HOME");
        var home = given ?? (own = Directory.CreateTempSubdirectory("nsb-").FullName);
        Assert.AreEqual(0, Directory.GetFileSystemEntries(home).Length, home + " is not empty");
        foreach (string name in Environment.GetEnvironmentVariables().Keys) {
            // live.py shows the helper's log after a failure.
            if (name.StartsWith("NANOSB_") && name != "NANOSB_HELPER_LOG") {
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
        // The exception does not say why: the same script once more, for its words.
        var said = "";
        Assert.ThrowsException<InvalidOperationException>(() => ManagedRuntime.runProvisioner(
            OperatingSystem.IsWindows(), null, command => Say(command, out said)));
        StringAssert.Contains(said, "sha256 mismatch");
        Assert.IsFalse(File.Exists(installed), "a bundle with the wrong sha256 was installed");
        Set("NANOSB_RUNTIME_SHA256", null);

        using var rt = Live.Limited("install and start", 120, ManagedRuntime.start);
        Assert.AreEqual(installed, rt.Proc.StartInfo.FileName);
        Live.ThenCleanUp(() => Live.WithLogs(new[] { run }, "create and exec", Live.CreateLimit, () => {
            var box = SandboxClient.connect(rt.Socket).create(Live.Value(Live.Spec(run)));
            var got = Live.Result(box.exec("echo", new List<string> { "first" }));
            Assert.AreEqual("""{"exit_code":0,"stdout":"first\n","stderr":""}""", got.ToJsonString());
        }), () => Live.CleanUp(rt.Socket, run));
    }

    /// Runs a command of the SDK's provisioner; what it writes goes to `said`.
    private static int Say(List<string> command, out string said) {
        var start = new ProcessStartInfo(command[0]) { RedirectStandardError = true };
        command.Skip(1).ToList().ForEach(start.ArgumentList.Add);
        start.Environment["NANOSB_VERSION"] = ManagedRuntime.sdkVersion();
        using var process = Process.Start(start)!;
        said = Live.Limited("the provisioner", 120, process.StandardError.ReadToEnd);
        process.WaitForExit();
        return process.ExitCode;
    }
}
