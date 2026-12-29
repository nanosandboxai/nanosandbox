package nanosandbox;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertThrows;
import static org.junit.jupiter.api.Assertions.assertTrue;

import java.io.BufferedReader;
import java.io.IOException;
import java.net.StandardProtocolFamily;
import java.net.UnixDomainSocketAddress;
import java.nio.channels.Channels;
import java.nio.channels.ServerSocketChannel;
import java.nio.channels.SocketChannel;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.Collections;
import java.util.List;
import org.junit.jupiter.api.Test;

/** Volumes of the host and shared volumes: the requests of the client and the builders. */
class SharedVolumesTest {

    /** Each {@code expect} is the whole request, in the order the SDK writes its fields. */
    private static final String SCENARIO = """
            {"id": "java_shared_volumes",
             "capabilities": ["lifecycle", "volumes", "shared_volumes"], "steps": [
              {"expect": {"type": "volume_create",
                          "volume": {"name": "home", "quota_bytes": 1073741824, "managed": true}},
               "respond": {"type": "volume", "name": "home", "used_bytes": 0, "managed": true}},
              {"expect": {"type": "create", "spec": {"image": "alpine:latest", "name": "box", "mounts": [
                          {"volume": "home", "guest_path": "/home/developer", "readonly": false},
                          {"volume": "data", "guest_path": "/data", "readonly": true}]}},
               "respond": {"type": "ok", "version": "1.0.0"}},
              {"expect": {"type": "volume_list"},
               "respond": {"type": "volumes", "volumes": [{"name": "home", "used_bytes": 0, "managed": true}]}},
              {"expect": {"type": "volume_get", "volume": "home"},
               "respond": {"type": "volume", "name": "home", "used_bytes": 0, "managed": true}},
              {"expect": {"type": "volume_checkpoint", "volume": "home"},
               "respond": {"type": "volume_checkpoint", "id": "v2", "volume": "home",
                           "created_at_ms": 2000, "reason": "manual", "disk_bytes": 64}},
              {"expect": {"type": "volume_checkpoints", "volume": "home"},
               "respond": {"type": "volume_checkpoints", "checkpoints": [
                 {"id": "v2", "volume": "home", "created_at_ms": 2000, "reason": "manual", "disk_bytes": 64},
                 {"id": "v1", "volume": "home", "created_at_ms": 1000, "reason": "stop", "disk_bytes": 64}]}},
              {"expect": {"type": "volume_restore", "volume": "home", "checkpoint": "v1"},
               "respond": {"type": "error", "code": "invalid_state", "message": "volume 'home' is in use"}},
              {"expect": {"type": "volume_restore", "volume": "home", "checkpoint": "v1"},
               "respond": {"type": "volume", "name": "home", "used_bytes": 0, "managed": true}},
              {"expect": {"type": "volume_copy", "volume": "home", "new_name": "home 2"},
               "respond": {"type": "volume", "name": "home 2", "used_bytes": 0, "managed": true}},
              {"expect": {"type": "volume_remove", "volume": "home 2"},
               "respond": {"type": "ok", "version": "1.0.0"}}
            ]}
            """;

    @Test
    void sendsExactlyTheDocumentedRequests() throws Exception {
        if (WindowsPipe.isWindows()) {
            // No named-pipe server API in Java: the harness serves the script.
            try (TestHarness h = TestHarness.serve(SCENARIO)) {
                checkCalls(h.socket);
            }
            return;
        }
        List<Json> steps = Json.parse(SCENARIO).getArr("steps");
        List<String> requests = Collections.synchronizedList(new ArrayList<>());
        Path sock = Files.createTempFile("nanosb-java-volumes", ".sock");
        Files.delete(sock); // the listener binds the path itself
        try (ServerSocketChannel listener = ServerSocketChannel.open(StandardProtocolFamily.UNIX)) {
            listener.bind(UnixDomainSocketAddress.of(sock));
            Thread server = new Thread(() -> serve(listener, steps, requests));
            server.setDaemon(true);
            server.start();
            checkCalls(sock.toString());
        } finally {
            Files.deleteIfExists(sock);
        }
        List<String> expected = new ArrayList<>();
        for (Json step : steps) {
            expected.add(step.get("expect").stringify());
        }
        assertEquals(expected, requests);
    }

    /** The same calls against the harness on every OS. */
    @Test
    void sharedVolumeCallsAgainstHarness() throws Exception {
        JsonTest.assumeHarness();
        try (TestHarness h = TestHarness.serve(SCENARIO)) {
            checkCalls(h.socket);
        }
    }

    private static void checkCalls(String socket) throws Exception {
        SandboxClient client = SandboxClient.connect(socket);
        assertTrue(client.supports("shared_volumes"));

        Json created = client.volumeCreate(VolumeBuilder.shared("home", 1L << 30).build());
        assertEquals("home", created.getStr("name"));
        assertTrue(created.getBool("managed"));

        Sandbox box = client.createWith(new SandboxBuilder("alpine:latest").withName("box")
                .withVolume("home", "/home/developer")
                .withVolume("data", "/data", true));
        assertEquals("box", box.getName());

        assertEquals("home", client.volumeList().get(0).getStr("name"));
        assertEquals("home", client.volumeGet("home").getStr("name"));
        assertEquals("v2", client.volumeCheckpoint("home").getStr("id"));

        List<Json> versions = client.volumeCheckpoints("home");
        assertEquals(2, versions.size());
        assertEquals("v2", versions.get(0).getStr("id"));
        assertEquals("v1", versions.get(1).getStr("id"));

        NanosbError inUse = assertThrows(NanosbError.class, () -> client.volumeRestore("home", "v1"));
        assertEquals("invalid_state", inUse.code());
        assertEquals("home", client.volumeRestore("home", "v1").getStr("name"));

        assertEquals("home 2", client.volumeCopy("home", "home 2").getStr("name"));
        client.volumeRemove("home 2");
    }

    @Test
    void folderVolumeIsNotManaged() {
        Json spec = new VolumeBuilder("data").withDir("/host/data").build();
        assertEquals("{\"name\":\"data\",\"dir\":\"/host/data\"}", spec.stringify());
        assertFalse(new VolumeBuilder("data").build().has("dir"));
    }

    /** Records the request of each connection and answers with the next step's {@code respond}. */
    private static void serve(ServerSocketChannel listener, List<Json> steps, List<String> requests) {
        try {
            while (true) {
                try (SocketChannel ch = listener.accept()) {
                    BufferedReader in = new BufferedReader(Channels.newReader(ch, StandardCharsets.UTF_8));
                    in.readLine(); // hello
                    writeLine(ch, "{\"type\":\"hello_ok\",\"protocol\":\"1.1.0\",\"helper_version\":\"test\","
                            + "\"capabilities\":[\"shared_volumes\",\"some_future_cap\"]}");
                    String request = in.readLine();
                    if (request != null) { // connect() only shakes hands
                        requests.add(request);
                        writeLine(ch, steps.get(requests.size() - 1).get("respond").stringify());
                    }
                }
            }
        } catch (IOException e) {
            // the test closes the listener when it is done
        }
    }

    private static void writeLine(SocketChannel ch, String line) throws IOException {
        Channels.newOutputStream(ch).write((line + "\n").getBytes(StandardCharsets.UTF_8));
    }
}
