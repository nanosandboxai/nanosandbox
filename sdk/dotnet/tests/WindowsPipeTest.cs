using System;
using System.Collections.Generic;
using System.IO;
using System.Net.Sockets;
using System.Text;

/// <summary>
/// The Windows endpoint (docs/protocol/protocol.md §2.1): pipe names, the
/// server identity decision and the dial. The pure parts run on every OS.
/// </summary>
[TestClass]
public class WindowsPipeTest {
    internal static String RepoFile(params String[] parts) {
        String? dir = AppContext.BaseDirectory;
        for (int i = 0; i < 12 && dir != null; i++) {
            String candidate = Path.Combine(dir, Path.Combine(parts));
            if (File.Exists(candidate)) {
                return candidate;
            }
            dir = Path.GetDirectoryName(dir.TrimEnd(Path.DirectorySeparatorChar));
        }
        throw new FileNotFoundException("not found above " + AppContext.BaseDirectory + ": " + Path.Combine(parts));
    }

    private static List<JsonValue> Vectors() {
        String text = File.ReadAllText(RepoFile("sdk", "conformance", "windows-endpoint-vectors.json"), Encoding.UTF8);
        return JsonValue.parse(text).arr("vectors");
    }

    [TestMethod]
    public void Test_PipeName_matches_every_vector() {
        List<JsonValue> vectors = Vectors();
        Assert.IsTrue(vectors.Count >= 15, "expected the full vector set");
        foreach (JsonValue v in vectors) {
            String path = v.str("path");
            Assert.AreEqual(v.str("normalized"), WindowsPipe.normalize(path, null), "normalized of " + path);
            Assert.AreEqual(v.str("pipe"), WindowsPipe.pipeName(path), "pipe of " + path);
        }
    }

    [TestMethod]
    public void Test_Vector_paths_are_absolute() {
        foreach (JsonValue v in Vectors()) {
            Assert.IsTrue(WindowsPipe.isAbsolute(v.str("path")), v.str("path"));
        }
        Assert.IsFalse(WindowsPipe.isAbsolute("helper.sock"));
        Assert.IsFalse(WindowsPipe.isAbsolute(".\\x"));
        Assert.IsFalse(WindowsPipe.isAbsolute("\\x"));
        Assert.IsFalse(WindowsPipe.isAbsolute("C:x"));
        Assert.IsTrue(WindowsPipe.isAbsolute("C:/x"));
        Assert.IsTrue(WindowsPipe.isAbsolute("//server/share/x"));
        Assert.IsTrue(WindowsPipe.isAbsolute("\\\\.\\x"));
    }

    [TestMethod]
    public void Test_Relative_paths_resolve_against_cwd() {
        String cwd = "C:\\Users\\alice\\.nanosandbox";
        String abs = WindowsPipe.pipeName("C:\\Users\\alice\\.nanosandbox\\helper.sock");
        Assert.AreEqual(abs, WindowsPipe.pipeName("helper.sock", cwd));
        Assert.AreEqual(abs, WindowsPipe.pipeName(".\\helper.sock", cwd));
        Assert.AreEqual(abs, WindowsPipe.pipeName("..\\.nanosandbox\\helper.sock", cwd));
        Assert.AreEqual(abs, WindowsPipe.pipeName("\\Users\\alice\\.nanosandbox\\helper.sock", cwd));
        Assert.AreEqual(abs, WindowsPipe.pipeName("c:helper.sock", cwd));
        Assert.AreEqual("d:\\helper.sock", WindowsPipe.normalize("D:helper.sock", cwd));
    }

    [TestMethod]
    public void Test_Relative_path_on_windows_uses_GetFullPath() {
        if (!OperatingSystem.IsWindows()) {
            Assert.Inconclusive("GetFullPathNameW resolution is Windows-only");
        }
        Assert.AreEqual(
            WindowsPipe.pipeName(Path.GetFullPath("helper.sock")),
            WindowsPipe.pipeName("helper.sock"));
    }

    [TestMethod]
    public void Test_Full_lowercase_specials() {
        Assert.AreEqual("i\u0307stanbul", WindowsPipe.toLowerFull("\u0130STANBUL"));
        Assert.AreEqual("\u03BF\u03B4\u03BF\u03C2", WindowsPipe.toLowerFull("\u039F\u0394\u039F\u03A3"));
        Assert.AreEqual("\u03C3", WindowsPipe.toLowerFull("\u03A3"));
        Assert.AreEqual("\u03C3\u03B1", WindowsPipe.toLowerFull("\u03A3\u0391"));
        // Case-ignorable characters are skipped on both sides.
        Assert.AreEqual("\u03B1\u03C3.s", WindowsPipe.toLowerFull("\u0391\u03A3.S"));
        Assert.AreEqual("\u03B1'\u03C2 x", WindowsPipe.toLowerFull("\u0391'\u03A3 X"));
        Assert.AreEqual("\u03B1\u03C2'", WindowsPipe.toLowerFull("\u0391\u03A3'"));
        // Supplementary planes: Deseret capital long I lowercases.
        Assert.AreEqual("\U00010428", WindowsPipe.toLowerFull("\U00010400"));
        Assert.AreEqual("\U0001F600", WindowsPipe.toLowerFull("\U0001F600"));
        // An unpaired surrogate becomes U+FFFD, as Rust's lossy conversion.
        Assert.AreEqual("a\uFFFDb", WindowsPipe.toLowerFull("A\uD800B"));
    }

    // Identity decision -------------------------------------------------

    private const String ME = "S-1-5-21-1-2-3-1001";
    private const String OTHER = "S-1-5-21-1-2-3-1002";
    private const String PIPE = "\\\\.\\pipe\\nanosb-0123456789abcdef";

    private static Func<String?> Owner(String sid) {
        return () => sid;
    }

    [TestMethod]
    public void Test_Judge_accepts_same_user_server() {
        WindowsPipe.judgeServer(ME, ME, 0, () => throw new InvalidOperationException("owner not consulted"), PIPE);
    }

    [TestMethod]
    public void Test_Judge_rejects_other_user_server() {
        var e = Assert.ThrowsException<UnauthorizedAccessException>(
            () => WindowsPipe.judgeServer(ME, OTHER, 0, Owner(ME), PIPE));
        StringAssert.Contains(e.Message, PIPE);
    }

    [TestMethod]
    public void Test_Judge_access_denied_falls_back_to_owner() {
        WindowsPipe.judgeServer(ME, null, WindowsPipe.ERROR_ACCESS_DENIED, Owner(ME), PIPE);
        var e = Assert.ThrowsException<UnauthorizedAccessException>(
            () => WindowsPipe.judgeServer(ME, null, WindowsPipe.ERROR_ACCESS_DENIED, Owner(OTHER), PIPE));
        StringAssert.Contains(e.Message, PIPE);
    }

    [TestMethod]
    public void Test_Judge_rejects_when_owner_lookup_fails() {
        var e = Assert.ThrowsException<UnauthorizedAccessException>(
            () => WindowsPipe.judgeServer(ME, null, WindowsPipe.ERROR_ACCESS_DENIED,
                () => throw new System.ComponentModel.Win32Exception(1), PIPE));
        StringAssert.Contains(e.Message, PIPE);
    }

    [TestMethod]
    public void Test_Judge_rejects_other_errors() {
        // ERROR_INVALID_HANDLE: no owner fallback.
        var e = Assert.ThrowsException<UnauthorizedAccessException>(
            () => WindowsPipe.judgeServer(ME, null, 6, Owner(ME), PIPE));
        StringAssert.Contains(e.Message, PIPE);
    }

    [TestMethod]
    public void Test_Judge_rejects_unknown_client_sid() {
        Assert.ThrowsException<UnauthorizedAccessException>(
            () => WindowsPipe.judgeServer(null, null, 0, Owner(ME), PIPE));
    }

    // Dial --------------------------------------------------------------

    [TestMethod]
    public void Test_Dial_missing_endpoint_is_not_found() {
        String path = TestEndpoint.TempEndpointPath();
        var e = Assert.ThrowsException<SocketException>(() => new Conn(path));
        Assert.AreEqual(SocketError.AddressNotAvailable, e.SocketErrorCode);
    }

    [TestMethod]
    public void Test_Dial_verifies_in_process_server() {
        using (FakeHelper h = new FakeHelper()) {
            h.pushScript("{\"type\":\"pong\",\"version\":\"1.0.0\"}");
            SandboxClient client = SandboxClient.connect(h.Path());
            Assert.AreEqual("1.0.0", client.ping());
            if (OperatingSystem.IsWindows()) {
                // The pipe name, not the path, is what the client opened.
                Assert.IsTrue(WindowsPipe.pipeName(h.Path()).StartsWith(WindowsPipe.PIPE_PREFIX));
            }
        }
    }

    [TestMethod]
    public void Test_Read_timeout_fires() {
        using (TestEndpoint ep = TestEndpoint.Listen(TestEndpoint.TempEndpointPath())) {
            Stream? server = null;
            var accept = new System.Threading.Thread(() => {
                try {
                    server = ep.Accept();
                    // Answer the hello, then stay silent.
                    var buf = new byte[1];
                    while (server.Read(buf, 0, 1) == 1 && buf[0] != (byte) '\n') { }
                    byte[] ok = Encoding.UTF8.GetBytes("{\"type\":\"hello_ok\",\"protocol\":\"1.1.0\",\"capabilities\":[]}\n");
                    server.Write(ok, 0, ok.Length);
                    server.Flush();
                } catch { }
            });
            accept.IsBackground = true;
            accept.Start();
            Conn conn = new Conn(ep.Path);
            try {
                conn.setReadTimeout(200);
                var started = DateTime.UtcNow;
                var e = Assert.ThrowsException<NanosbError>(() => conn.recv());
                Assert.AreEqual("transport", e.errorCode);
                Assert.IsTrue(DateTime.UtcNow - started < TimeSpan.FromSeconds(5));
            } finally {
                conn.close();
                accept.Join(2000);
                server?.Dispose();
            }
        }
    }
}
