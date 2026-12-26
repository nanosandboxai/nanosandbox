package nanosandbox;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertTrue;

import java.util.List;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.condition.EnabledIfEnvironmentVariable;

/**
 * The smoke test: most verbs once, through {@code ManagedRuntime}, on a real
 * sandbox. The exact checks are in the live corpus ({@link LiveCorpusTest}).
 *
 * <p>Opt-in: without NANOSB_E2E=1 it stays out of the unit run. With it, a
 * missing helper or image is a failure, never a skip. NANOSB_TEST_IMAGE sets
 * the image.
 *
 * <pre>NANOSB_E2E=1 mvn -f sdk/java/pom.xml test -Dtest=E2ETest</pre>
 */
@EnabledIfEnvironmentVariable(named = "NANOSB_E2E", matches = "1", disabledReason = LiveSupport.WHY_NOT)
class E2ETest {

  @Test
  void liveMicroVmSmoke() throws Exception {
    LiveSupport.helperBin();
    String name = "jvsmoke" + ProcessHandle.current().pid();
    try (ManagedRuntime rt = ManagedRuntime.start()) {
      try {
        LiveSupport.limited("the smoke test", 180, () -> smoke(rt, name));
      } catch (Exception | AssertionError e) {
        throw new AssertionError(e + LiveSupport.boxLogs(List.of(name)), e);
      } finally {
        LiveSupport.cleanUp(rt.socket.toString(), name);
      }
    }
  }

  private static Void smoke(ManagedRuntime rt, String name) throws Exception {
    SandboxClient client = SandboxClient.connect(rt.socket.toString());
    assertFalse(client.capabilities().isEmpty());

    Sandbox box = client.createWith(new SandboxBuilder(LiveSupport.IMAGE).withName(name).withResources(1, 256));
    assertEquals("running", box.state());
    assertEquals(name, client.get(name).getStr("name"));

    Json out = box.exec("echo", new String[] {"hello-from-live"});
    assertEquals(0, out.getInt("exit_code"));
    assertEquals("hello-from-live", out.getStr("stdout").trim());

    box.fsWrite("/tmp/live-conformance", "written-by-live".getBytes(), false);
    assertEquals("written-by-live", box.fsReadToString("/tmp/live-conformance"));
    assertTrue(box.fsExists("/tmp/live-conformance"));
    box.fsMkdir("/tmp/live-conformance-dir", true);
    Json stat = box.fsStat("/tmp/live-conformance-dir");
    Json inner = stat.has("stat") ? stat.get("stat") : stat;
    assertTrue(inner.getBool("is_dir"));

    assertFalse(box.logs(10).isEmpty());
    assertTrue(box.metrics().getInt("disk_used_bytes") > 0);
    assertTrue(names(client.list(true)).contains(name));

    StringBuilder streamOut = new StringBuilder();
    Json execReq = Json.object();
    execReq.set("command", Json.ofString("echo"));
    Json execArgs = Json.array();
    execArgs.add(Json.ofString("hello-stream"));
    execReq.set("args", execArgs);
    int streamCode = box.execStream(execReq, ev -> {
      if ("stdout".equals(ev.getStr("event"))) streamOut.append(ev.getStr("data"));
    });
    assertEquals(0, streamCode);
    assertEquals("hello-stream", streamOut.toString().trim());

    Json shellOut = box.shell("echo hello-shell");
    assertEquals(0, shellOut.getInt("exit_code"));
    assertEquals("hello-shell", shellOut.getStr("stdout").trim());

    Sandbox.AttachSession session = box.attachSession();
    session.close();

    box.secretSet("LIVE_TOKEN", "s3cr3t");
    List<Json> secrets = box.secretList();
    assertTrue(secrets.stream().anyMatch(s -> "LIVE_TOKEN".equals(s.getStr("key"))));
    for (Json s : secrets) {
      if (s.has("value") && !s.get("value").isNull()) {
        assertTrue(s.getStr("value").isEmpty(), "secret value must be redacted");
      }
    }
    box.secretRemove("LIVE_TOKEN");

    box.pause();
    assertEquals("running", box.state());
    box.resume();
    assertEquals("after-resume", box.exec("echo", new String[] {"after-resume"}).getStr("stdout").trim());

    String vol = name + "-vol";
    box.volumeCreate(vol, rt.dir.resolve("vol-data").toString());
    assertTrue(names(box.volumeList()).contains(vol));
    box.volumeRemove(vol);

    Json snap = box.snapshotCreate(null);
    String snapId = snap.getStr("id");
    assertTrue(client.snapshots().stream().anyMatch(s -> snapId.equals(s.getStr("id"))));
    box.snapshotRestore(snapId, name + "-restored");
    box.snapshotRemove(snapId);
    client.sandbox(name + "-restored").remove(true);

    box.stop(true);
    client.sandbox(name).remove(true);
    assertFalse(names(client.list(true)).contains(name));
    return null;
  }

  private static List<String> names(List<Json> list) {
    return list.stream().map(j -> j.getStr("name")).toList();
  }
}