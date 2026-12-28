using System.Collections.Generic;
using System;
using System.IO;
using System.Threading;

[TestClass]
public class JsonTest {
    [TestMethod]
    public void Test_Stringify_when_building_request() {
        JsonValue req = JsonValue.makeObject();
        req.put("type", JsonValue.of("ping"));
        req.put("n", JsonValue.of(42L));
        req.put("f", JsonValue.of(1.5));
        req.put("flag", JsonValue.of(true));
        req.put("nil", JsonValue.ofNull());
        JsonValue arr = JsonValue.makeArray();
        arr.add(JsonValue.of("a"));
        arr.add(JsonValue.of(2L));
        req.put("list", arr);
        Assert.AreEqual("{\"type\":\"ping\",\"n\":42,\"f\":1.5,\"flag\":true,\"nil\":null,\"list\":[\"a\",2]}", req.stringify());
    }

    [TestMethod]
    public void Test_Parse_when_reading_response() {
        JsonValue parsed = JsonValue.parse("{\"a\":1,\"b\":[true,null,\"x\"],\"c\":{\"d\":2.5}}");
        Assert.AreEqual(1L, parsed.intVal("a"));
        Assert.AreEqual(true, parsed.get("b").getAt(0).boolValue);
        Assert.AreEqual(true, parsed.get("b").getAt(1).isNull());
        Assert.AreEqual("x", parsed.get("b").getAt(2).stringValue);
        Assert.AreEqual(2.5, parsed.get("c").num("d"));
    }

    [TestMethod]
    public void Test_Stringify_when_escaping() {
        JsonValue s = JsonValue.of("line1\nline2 \"quoted\" \\ back");
        Assert.AreEqual("\"line1\\nline2 \\\"quoted\\\" \\\\ back\"", s.stringify());
    }

    [TestMethod]
    public void Test_Stringify_when_control_characters() {
        // Ctrl-C, Escape: what a console session sends.
        Assert.AreEqual("\"\\u0003\\u001b[A\"", JsonValue.of("\u0003\u001b[A").stringify());
    }

    [TestMethod]
    public void Test_Stringify_when_decimal_comma_culture() {
        var before = System.Globalization.CultureInfo.CurrentCulture;
        System.Globalization.CultureInfo.CurrentCulture = new System.Globalization.CultureInfo("cs-CZ");
        try {
            Assert.AreEqual("1.5", JsonValue.of(1.5).stringify());
        } finally {
            System.Globalization.CultureInfo.CurrentCulture = before;
        }
    }

    [TestMethod]
    public void Test_Wait_returns_WaitResult_and_sends_timeout() {
        using (FakeHelper h = new FakeHelper()) {
            h.pushScript("{\"type\":\"wait\",\"exit_code\":137,\"exited_at_ms\":1234,\"state\":\"stopped\"}");
            SandboxClient client = SandboxClient.connect(h.Path());
            WaitResult r = client.sandbox("box").wait(TimeSpan.FromSeconds(30));
            Assert.AreEqual(137, r.ExitCode);
            Assert.AreEqual(1234UL, r.ExitedAtMs);
            Assert.AreEqual("stopped", r.State);
            Assert.IsTrue(h.requests()[0].Contains("\"type\":\"wait\""));
            Assert.IsTrue(h.requests()[0].Contains("\"timeout_secs\":30"));
        }
    }

    [TestMethod]
    public void Test_Wait_omits_timeout_when_null() {
        using (FakeHelper h = new FakeHelper()) {
            h.pushScript("{\"type\":\"wait\",\"exit_code\":0,\"exited_at_ms\":5,\"state\":\"stopped\"}");
            SandboxClient client = SandboxClient.connect(h.Path());
            client.sandbox("box").wait(null);
            Assert.IsFalse(h.requests()[0].Contains("timeout_secs"));
        }
    }

    [TestMethod]
    public void Test_WaitResult_decoding() {
        JsonValue resp = JsonValue.parse("{\"type\":\"wait\",\"exit_code\":137,\"exited_at_ms\":1234,\"state\":\"stopped\"}");
        WaitResult r = new WaitResult((int) resp.intVal("exit_code"), (ulong) resp.intVal("exited_at_ms"), resp.str("state"));
        Assert.AreEqual(137, r.ExitCode);
        Assert.AreEqual(1234UL, r.ExitedAtMs);
        Assert.AreEqual("stopped", r.State);
    }

    [TestMethod]
    public void Test_KillWith_sends_signal() {
        using (FakeHelper h = new FakeHelper()) {
            h.pushScript("{\"type\":\"ok\",\"version\":\"1\"}");
            SandboxClient client = SandboxClient.connect(h.Path());
            client.sandbox("box").killWith(15);
            Assert.IsTrue(h.requests()[0].Contains("\"type\":\"kill\""));
            Assert.IsTrue(h.requests()[0].Contains("\"signal\":15"));
        }
    }

    [TestMethod]
    public void Test_Long_non_ascii_text_is_kept() {
        // Whatever a read's size, one half has a character across its end.
        String half = new String('\u00e9', 60000);
        String text = half + "a" + half;
        using (FakeHelper h = new FakeHelper()) {
            h.pushScript("{\"type\":\"fs_content\",\"content\":\"" + text + "\"}");
            SandboxClient client = SandboxClient.connect(h.Path());
            Assert.IsTrue(client.sandbox("box").fsReadToString("/tmp/a") == text);
        }
    }

    [TestMethod]
    public void Test_Restart_sends_restart() {
        using (FakeHelper h = new FakeHelper()) {
            h.pushScript("{\"type\":\"ok\",\"version\":\"1\"}");
            SandboxClient client = SandboxClient.connect(h.Path());
            client.sandbox("box").restart();
            Assert.IsTrue(h.requests()[0].Contains("\"type\":\"restart\""));
        }
    }

    [TestMethod]
    public void Test_Start_sends_the_environment_to_a_helper_that_takes_it() {
        var env = new Dictionary<String, String> { ["K"] = "v" };
        using (FakeHelper h = new FakeHelper()) {
            Sandbox box = SandboxClient.connect(h.Path()).sandbox("box");
            NanosbError e = Assert.ThrowsException<NanosbError>(() => box.start(env));
            Assert.AreEqual("unsupported", e.errorCode);
        }
        using (FakeHelper h = new FakeHelper("{\"type\":\"hello_ok\",\"protocol\":\"1.0.0\",\"capabilities\":[\"lifecycle\",\"start_env\"]}")) {
            h.pushScript("{\"type\":\"ok\",\"version\":\"1\"}");
            SandboxClient.connect(h.Path()).sandbox("box").start(env);
            StringAssert.Contains(h.requests()[0], "\"env\":{\"K\":\"v\"}");
        }
    }

    [TestMethod]
    public void Test_Wait_error_throws() {
        using (FakeHelper h = new FakeHelper()) {
            h.pushScript("{\"type\":\"error\",\"code\":\"not_found\",\"message\":\"no such sandbox\"}");
            SandboxClient client = SandboxClient.connect(h.Path());
            try {
                client.sandbox("box").wait(TimeSpan.FromSeconds(5));
                Assert.Fail("expected NanosbError");
            } catch (NanosbError e) {
                Assert.AreEqual("not_found", e.errorCode);
            }
        }
    }

    [TestMethod]
    public void Test_A_volume_can_be_created_without_a_folder() {
        using (FakeHelper h = new FakeHelper()) {
            h.pushScript("{\"type\":\"volume\",\"name\":\"data\",\"used_bytes\":0}");
            SandboxClient client = SandboxClient.connect(h.Path());
            client.sandbox("box").volumeCreate("data", null);
            JsonValue volume = JsonValue.parse(h.requests()[0]).get("volume");
            Assert.AreEqual("{\"name\":\"data\"}", volume.stringify());
        }
    }
}

/// A minimal fake helper: accepts one connection per call, answers the hello
/// handshake, and replies to each request with the next scripted frame (or
/// frames, one per line).
/// Listens on a Unix socket, or on Windows on the named pipe of the endpoint
/// path plus the endpoint file (TestEndpoint).
class FakeHelper : IDisposable {
    private TestEndpoint listener;
    private String path;
    private Queue<String> responses = new Queue<String>();
    private List<String> requestList = new List<String>();
    private List<String> helloList = new List<String>();
    private Thread thread;
    private volatile bool running = true;
    private String helloFrame;

    public FakeHelper() : this("{\"type\":\"hello_ok\",\"protocol\":\"1.0.0\",\"capabilities\":[\"exec\",\"lifecycle\",\"wait\",\"restart\"]}") {
    }

    /// A fake helper that answers every hello with `helloFrame`.
    public FakeHelper(String helloFrame) {
        this.helloFrame = helloFrame;
        path = TestEndpoint.TempEndpointPath();
        listener = TestEndpoint.Listen(path);
        thread = new Thread(AcceptLoop);
        thread.IsBackground = true;
        thread.Start();
    }

    private volatile Exception? broken;

    public String Path() { return path; }

    public void pushScript(String frame) {
        lock (responses) { responses.Enqueue(frame); }
    }

    public List<String> requests() {
        lock (requestList) { return new List<String>(requestList); }
    }

    public List<String> hellos() {
        lock (helloList) { return new List<String>(helloList); }
    }

    private void AcceptLoop() {
        while (running) {
            Stream conn;
            try { conn = listener.Accept(); } catch { break; }
            Thread t = new Thread(() => Handle(conn));
            t.IsBackground = true;
            t.Start();
        }
    }

    private void Handle(Stream conn) {
        try {
            String hello = ReadLine(conn);
            if (hello == null) return;
            lock (helloList) { helloList.Add(hello); }
            Send(conn, helloFrame);
            String line;
            while ((line = ReadLine(conn)) != null) {
                lock (requestList) { requestList.Add(line); }
                String resp;
                lock (responses) {
                    if (responses.Count == 0) return;
                    resp = responses.Dequeue();
                }
                Send(conn, resp);
            }
        } catch (Exception e) {
            if (e is not (IOException or ObjectDisposedException)) broken = e;
        } finally {
            try { conn.Dispose(); } catch { }
        }
    }

    private static void Send(Stream conn, String line) {
        byte[] bytes = System.Text.Encoding.UTF8.GetBytes(line + "\n");
        conn.Write(bytes, 0, bytes.Length);
        conn.Flush();
    }

    private static String ReadLine(Stream conn) {
        var buf = new byte[1];
        var bytes = new List<byte>();
        while (true) {
            int n = conn.Read(buf, 0, 1);
            if (n <= 0) return null;
            if (buf[0] == (byte) '\n') return System.Text.Encoding.UTF8.GetString(bytes.ToArray());
            bytes.Add(buf[0]);
        }
    }

    public void Dispose() {
        running = false;
        listener.Dispose();
        // A test that failed did so for that.
        Assert.IsNull(broken, "the fake helper broke: " + broken);
    }
}
