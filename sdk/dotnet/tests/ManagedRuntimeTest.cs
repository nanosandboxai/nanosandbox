using System;
using System.Collections.Generic;
using System.IO;

/// <summary>ManagedRuntime's OS decisions, checked for both OSes on every OS.</summary>
[TestClass]
public class ManagedRuntimeTest {
    private static Func<String, String?> Env(Dictionary<String, String> vars) {
        return k => vars.TryGetValue(k, out var v) ? v : null;
    }

    private static Func<String, bool> Files(params String[] present) {
        var set = new HashSet<String>(present);
        return p => set.Contains(p);
    }

    private static String Lf(String s) {
        return s.Replace("\r\n", "\n");
    }

    [TestMethod]
    public void Test_Embedded_provisioners_match_the_scripts() {
        Assert.AreEqual(
            Lf(File.ReadAllText(WindowsPipeTest.RepoFile("scripts", "sdk", "ensure-runtime.sh"))),
            Lf(ManagedRuntime.EmbeddedProvisioner),
            "embedded ensure-runtime.sh is out of sync with scripts/sdk/ensure-runtime.sh");
        Assert.AreEqual(
            Lf(File.ReadAllText(WindowsPipeTest.RepoFile("scripts", "sdk", "ensure-runtime.ps1"))),
            Lf(ManagedRuntime.EmbeddedProvisionerPs1),
            "embedded ensure-runtime.ps1 is out of sync with scripts/sdk/ensure-runtime.ps1");
        Assert.AreSame(ManagedRuntime.EmbeddedProvisionerPs1, ManagedRuntime.embeddedProvisioner(true));
        Assert.AreSame(ManagedRuntime.EmbeddedProvisioner, ManagedRuntime.embeddedProvisioner(false));
    }

    [TestMethod]
    public void Test_Helper_name() {
        Assert.AreEqual("nanosb-runtime.exe", ManagedRuntime.runtimeBinName(true));
        Assert.AreEqual("nanosb-runtime", ManagedRuntime.runtimeBinName(false));
    }

    [TestMethod]
    public void Test_Home_defaults() {
        Assert.AreEqual("C:\\Users\\alice\\.nanosandbox",
            ManagedRuntime.nanosbHome(true, Env(new() { ["USERPROFILE"] = "C:\\Users\\alice" })));
        Assert.AreEqual("C:\\Users\\alice\\.nanosandbox",
            ManagedRuntime.nanosbHome(true, Env(new() { ["USERPROFILE"] = "C:\\Users\\alice\\", ["HOME"] = "/x" })));
        Assert.AreEqual("D:\\nb", ManagedRuntime.nanosbHome(true, Env(new() { ["NANOSB_HOME"] = "D:\\nb" })));
        Assert.AreEqual("/nb", ManagedRuntime.nanosbHome(false, Env(new() { ["NANOSB_HOME"] = "/nb" })));
        Assert.AreEqual(
            Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.UserProfile), ".nanosandbox"),
            ManagedRuntime.nanosbHome(false, Env(new())));
    }

    [TestMethod]
    public void Test_Windows_lookup_order() {
        var env = new Dictionary<String, String> {
            ["USERPROFILE"] = "C:\\Users\\alice",
            ["PATH"] = "C:\\Windows\\System32;\"C:\\Tools\\nb\";",
        };
        String cwd = "C:\\src\\nanosandbox\\sdk\\dotnet";
        String dev = "C:\\src\\nanosandbox\\target\\debug\\nanosb-runtime.exe";
        String onPath = "C:\\Tools\\nb\\nanosb-runtime.exe";
        String home = "C:\\Users\\alice\\.nanosandbox\\bin\\nanosb-runtime.exe";
        String custom = "E:\\x\\helper.exe";

        Assert.IsNull(ManagedRuntime.findRuntimeBin(true, Env(env), Files(), cwd));
        Assert.AreEqual(dev, ManagedRuntime.findRuntimeBin(true, Env(env), Files(dev), cwd));
        Assert.AreEqual(onPath, ManagedRuntime.findRuntimeBin(true, Env(env), Files(dev, onPath), cwd));
        Assert.AreEqual(home, ManagedRuntime.findRuntimeBin(true, Env(env), Files(dev, onPath, home), cwd));
        env["NANOSB_RUNTIME_BIN"] = custom;
        Assert.AreEqual(custom, ManagedRuntime.findRuntimeBin(true, Env(env), Files(dev, onPath, home, custom), cwd));
        // A NANOSB_RUNTIME_BIN that does not exist falls through.
        Assert.AreEqual(home, ManagedRuntime.findRuntimeBin(true, Env(env), Files(dev, onPath, home), cwd));
        env.Remove("NANOSB_RUNTIME_BIN");
        env["NANOSB_HOME"] = "D:\\nb";
        Assert.AreEqual("D:\\nb\\bin\\nanosb-runtime.exe",
            ManagedRuntime.findRuntimeBin(true, Env(env), Files(home, "D:\\nb\\bin\\nanosb-runtime.exe"), cwd));
    }

    [TestMethod]
    public void Test_Windows_does_not_find_the_posix_name() {
        var env = new Dictionary<String, String> { ["NANOSB_HOME"] = "D:\\nb" };
        Assert.IsNull(ManagedRuntime.findRuntimeBin(true, Env(env), Files("D:\\nb\\bin\\nanosb-runtime"), "C:\\"));
    }

    [TestMethod]
    public void Test_Posix_lookup_order() {
        var env = new Dictionary<String, String> { ["NANOSB_HOME"] = "/h", ["PATH"] = "/usr/bin:/opt/nb" };
        Assert.AreEqual("/r/target/debug/nanosb-runtime",
            ManagedRuntime.findRuntimeBin(false, Env(env), Files("/r/target/debug/nanosb-runtime"), "/r/sdk/dotnet"));
        Assert.AreEqual("/opt/nb/nanosb-runtime",
            ManagedRuntime.findRuntimeBin(false, Env(env), Files("/r/target/debug/nanosb-runtime", "/opt/nb/nanosb-runtime"), "/r/sdk/dotnet"));
        Assert.AreEqual("/h/bin/nanosb-runtime",
            ManagedRuntime.findRuntimeBin(false, Env(env), Files("/opt/nb/nanosb-runtime", "/h/bin/nanosb-runtime"), "/r"));
    }

    [TestMethod]
    public void Test_Windows_parent_dir() {
        Assert.AreEqual("C:\\a", ManagedRuntime.parentDir(true, "C:\\a\\b"));
        Assert.AreEqual("C:\\", ManagedRuntime.parentDir(true, "C:\\a"));
        Assert.IsNull(ManagedRuntime.parentDir(true, "C:\\"));
        Assert.AreEqual("\\\\srv\\share", ManagedRuntime.parentDir(true, "\\\\srv\\share\\x"));
    }

    [TestMethod]
    public void Test_PowerShell_path() {
        Assert.AreEqual("C:\\Windows\\System32\\WindowsPowerShell\\v1.0\\powershell.exe",
            ManagedRuntime.windowsPowerShell(Env(new())));
        Assert.AreEqual("D:\\WINNT\\System32\\WindowsPowerShell\\v1.0\\powershell.exe",
            ManagedRuntime.windowsPowerShell(Env(new() { ["SystemRoot"] = "D:\\WINNT\\" })));
        Assert.AreEqual("E:\\Win\\System32\\WindowsPowerShell\\v1.0\\powershell.exe",
            ManagedRuntime.windowsPowerShell(Env(new() { ["SYSTEMROOT"] = "E:\\Win" })));
    }

    [TestMethod]
    public void Test_Provisioner_command_lines() {
        CollectionAssert.AreEqual(
            new List<String> {
                "C:\\Windows\\System32\\WindowsPowerShell\\v1.0\\powershell.exe",
                "-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-File", "C:\\s\\ensure-runtime.ps1",
            },
            ManagedRuntime.provisionerCommand("C:\\s\\ensure-runtime.ps1", true, Env(new() { ["SystemRoot"] = "C:\\Windows" })));
        CollectionAssert.AreEqual(
            new List<String> { "bash", "/s/ensure-runtime.sh" },
            ManagedRuntime.provisionerCommand("/s/ensure-runtime.sh", false, Env(new())));
    }

    [TestMethod]
    public void Test_Finds_the_repo_script_per_os() {
        var none = Env(new());
        Assert.AreEqual("C:\\r\\scripts\\sdk\\ensure-runtime.ps1",
            ManagedRuntime.findProvisioner(true, none, Files("C:\\r\\scripts\\sdk\\ensure-runtime.ps1", "C:\\r\\scripts\\sdk\\ensure-runtime.sh"), "C:\\r\\sdk\\dotnet\\bin\\Debug"));
        Assert.IsNull(ManagedRuntime.findProvisioner(true, none, Files("C:\\r\\scripts\\sdk\\ensure-runtime.sh"), "C:\\r\\sdk"));
        Assert.AreEqual("/r/scripts/sdk/ensure-runtime.sh",
            ManagedRuntime.findProvisioner(false, none, Files("/r/scripts/sdk/ensure-runtime.sh"), "/r/sdk/dotnet/bin"));
        var custom = Env(new() { ["NANOSB_PROVISIONER"] = "E:\\p.ps1" });
        Assert.AreEqual("E:\\p.ps1", ManagedRuntime.findProvisioner(true, custom, Files("E:\\p.ps1"), "C:\\r"));
        // The real repo copy is found from the test binary on this OS.
        bool windows = OperatingSystem.IsWindows();
        String? found = ManagedRuntime.findProvisioner(windows, none, File.Exists, AppContext.BaseDirectory);
        Assert.AreEqual(WindowsPipeTest.RepoFile("scripts", "sdk", ManagedRuntime.provisionerName(windows)), found);
    }

    [TestMethod]
    public void Test_Runs_found_script() {
        foreach (bool windows in new[] { true, false }) {
            List<String>? seen = null;
            ManagedRuntime.runProvisioner(windows, "found-script", cmd => { seen = cmd; return 0; });
            Assert.IsNotNull(seen);
            Assert.AreEqual("found-script", seen![seen.Count - 1]);
            Assert.AreEqual(windows ? "-File" : "bash", windows ? seen[seen.Count - 2] : seen[0]);
            if (windows) {
                StringAssert.EndsWith(seen[0], "\\System32\\WindowsPowerShell\\v1.0\\powershell.exe");
            }
        }
    }

    [TestMethod]
    public void Test_Runs_embedded_copy_from_a_temp_file() {
        foreach (bool windows in new[] { true, false }) {
            String? script = null;
            String? text = null;
            ManagedRuntime.runProvisioner(windows, null, cmd => {
                script = cmd[cmd.Count - 1];
                text = File.ReadAllText(script);
                return 0;
            });
            StringAssert.EndsWith(script, windows ? ".ps1" : ".sh");
            Assert.AreEqual(ManagedRuntime.embeddedProvisioner(windows), text);
            Assert.IsFalse(File.Exists(script), "temp provisioner not removed");
        }
    }

    [TestMethod]
    public void Test_Provisioner_failure_throws() {
        var e = Assert.ThrowsException<InvalidOperationException>(
            () => ManagedRuntime.runProvisioner(true, "x.ps1", _ => 3));
        StringAssert.Contains(e.Message, "ensure-runtime.ps1 exited 3");
    }

    [TestMethod]
    public void Test_Process_and_endpoint_policy() {
        Assert.IsFalse(ManagedRuntime.killEntireTree(true));
        Assert.IsTrue(ManagedRuntime.killEntireTree(false));
        StringAssert.StartsWith(ManagedRuntime.endpointDir(false), "/tmp/nanosb-e2e-");
        StringAssert.StartsWith(ManagedRuntime.endpointDir(true), Path.Combine(Path.GetTempPath(), "nanosb-e2e-"));
    }
}
