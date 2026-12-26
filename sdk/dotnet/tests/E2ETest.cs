using System.Text;

/// <summary>
/// The smoke test: most verbs once, through `ManagedRuntime`, on a real
/// sandbox. The exact checks are in the live corpus (LiveCorpusTest.cs).
///
/// Opt-in: without NANOSB_E2E=1 it stays out of the unit run. With it, a
/// missing helper or image is a failure, never a skip. NANOSB_TEST_IMAGE sets
/// the image.
///
///   NANOSB_E2E=1 dotnet test sdk/dotnet --filter E2ETest
/// </summary>
[TestClass]
public class E2ETest {
    [TestMethod]
    public void LiveMicroVmSmoke() {
        Live.Only();
        Live.HelperBin();
        var name = "netsmoke" + Environment.ProcessId;
        using var rt = ManagedRuntime.start();
        try {
            Live.Limited("the smoke test", 180, () => Smoke(rt, name));
        } catch (Exception e) {
            throw new Exception(e.Message + Live.BoxLogs(new[] { name }), e);
        } finally {
            Live.CleanUp(rt.Socket, name);
        }
    }

    private static void Smoke(ManagedRuntime rt, String name) {
        var client = SandboxClient.connect(rt.Socket);
        Assert.IsTrue(client.capabilities().Count > 0);

        var spec = new SandboxBuilder(Live.Image).withName(name).withResources(1, 256).build();
        var box = client.create(spec);
        Assert.AreEqual("running", box.state().str("state"));
        Assert.AreEqual(name, client.get(name).str("name"));

        var outv = box.exec("echo", new List<String> { "hello-from-live" });
        Assert.AreEqual(0L, outv.intVal("exit_code"));
        Assert.AreEqual("hello-from-live", outv.str("stdout").Trim());

        box.fsWrite("/tmp/live-conformance", Encoding.UTF8.GetBytes("written-by-live"), false);
        Assert.AreEqual("written-by-live", box.fsReadToString("/tmp/live-conformance"));
        Assert.IsTrue(box.fsExists("/tmp/live-conformance"));
        box.fsMkdir("/tmp/live-conformance-dir", true);
        var stat = box.fsStat("/tmp/live-conformance-dir");
        var inner = stat.has("stat") ? stat.get("stat") : stat;
        Assert.IsTrue(inner.boolVal("is_dir"));

        Assert.IsTrue(box.logsWith(10, -1, null).arr("lines").Count > 0);
        Assert.IsTrue(box.metrics().intVal("disk_used_bytes") > 0);
        Assert.IsTrue(Names(client.list(true)).Contains(name));

        var streamOut = new StringBuilder();
        var execReq = JsonValue.makeObject();
        execReq.put("command", JsonValue.of("echo"));
        var execArgs = JsonValue.makeArray();
        execArgs.add(JsonValue.of("hello-stream"));
        execReq.put("args", execArgs);
        var streamCode = box.execStream(execReq, ev => {
            if ("stdout" == ev.str("event")) streamOut.Append(ev.str("data"));
        });
        Assert.AreEqual(0, streamCode);
        Assert.AreEqual("hello-stream", streamOut.ToString().Trim());

        var shellOut = box.shell("echo hello-shell");
        Assert.AreEqual(0L, shellOut.intVal("exit_code"));
        Assert.AreEqual("hello-shell", shellOut.str("stdout").Trim());

        var session = box.attachSession();
        session.close();

        box.secretSet("LIVE_TOKEN", "s3cr3t");
        var secrets = box.secretList();
        Assert.IsTrue(secrets.Exists(s => s.str("key") == "LIVE_TOKEN"));
        foreach (var s in secrets) {
            if (s.has("value") && !s.get("value").isNull()) {
                Assert.AreEqual("", s.str("value"), "secret value must be redacted");
            }
        }
        box.secretRemove("LIVE_TOKEN");

        box.pause();
        Assert.AreEqual("running", box.state().str("state"));
        box.resume();
        Assert.AreEqual("after-resume", box.exec("echo", new List<String> { "after-resume" }).str("stdout").Trim());

        var vol = name + "-vol";
        box.volumeCreate(vol, Path.Combine(rt.Dir, "vol-data"));
        Assert.IsTrue(Names(box.volumeList()).Contains(vol));
        box.volumeRemove(vol);

        var snap = box.snapshotCreate(null);
        var snapId = snap.str("id");
        Assert.IsTrue(client.snapshots().Exists(s => s.str("id") == snapId));
        box.snapshotRestore(snapId, name + "-restored");
        box.snapshotRemove(snapId);
        client.sandbox(name + "-restored").remove(true);

        box.stop(true);
        client.sandbox(name).remove(true);
        Assert.IsFalse(Names(client.list(true)).Contains(name));
    }

    private static List<String> Names(List<JsonValue> list) {
        var names = new List<String>();
        foreach (var j in list) {
            names.Add(j.str("name"));
        }
        return names;
    }
}