// Quickstart: create a sandbox, run a command, use the filesystem, read the
// logs, then stop and remove it.
//
//   mvn -q -f sdk/java/pom.xml compile
//   java -cp sdk/java/target/classes sdk/java/examples/Quickstart.java [socket]
//
// Endpoint: the first argument, else NANOSB_SOCKET; with neither, the example
// starts its own helper with ManagedRuntime (provisioning it if needed).
// Image: NANOSB_EXAMPLE_IMAGE (default docker.io/library/alpine:latest).

import java.nio.charset.StandardCharsets;
import java.util.List;
import nanosandbox.Json;
import nanosandbox.ManagedRuntime;
import nanosandbox.NanosbError;
import nanosandbox.Sandbox;
import nanosandbox.SandboxClient;

public class Quickstart {

    static final String LANG = "java";

    public static void main(String[] args) {
        try {
            run(args);
            System.out.println("OK");
        } catch (Exception e) {
            System.err.println("error: " + e);
            System.exit(1);
        }
    }

    static void run(String[] args) throws Exception {
        String socket = args.length > 0 ? args[0] : System.getenv("NANOSB_SOCKET");
        ManagedRuntime rt = null;
        SandboxClient client = null;
        String name = "example-" + LANG + "-" + ProcessHandle.current().pid();
        try {
            if (socket != null && !socket.isEmpty()) {
                System.out.println("mode: connect " + socket);
            } else {
                rt = ManagedRuntime.start();
                socket = rt.socket.toString();
                System.out.println("mode: managed " + socket);
            }
            client = SandboxClient.connect(socket);
            System.out.println("protocol: " + client.protocolVersion());
            System.out.println("capabilities: " + String.join(",", client.capabilities()));

            String image = env("NANOSB_EXAMPLE_IMAGE", "docker.io/library/alpine:latest");
            Json spec = Json.object();
            spec.set("image", Json.ofString(image));
            spec.set("name", Json.ofString(name));
            spec.set("cpus", Json.ofNumber(1));
            spec.set("memory_mb", Json.ofNumber(512));
            spec.set("detached", Json.ofBool(true));
            Sandbox box = client.create(spec);
            System.out.println("created " + name + " (" + box.state() + ")");

            Json out = box.exec("sh", new String[] {"-c", "echo hello from " + LANG + " SDK; uname -sm"});
            System.out.println("exec exit=" + out.getInt("exit_code"));
            printLines(out.getStr("stdout"));

            String content = "written by the " + LANG + " SDK\n";
            box.fsWrite("/tmp/example.txt", content.getBytes(StandardCharsets.UTF_8), false);
            String back = box.fsReadToString("/tmp/example.txt");
            System.out.println("fs read: " + (back == null ? "" : back.trim()));
            if (!content.equals(back)) {
                throw new IllegalStateException("fs read mismatch: " + back);
            }

            List<Json> lines = box.logs(5);
            System.out.println("logs: " + lines.size() + " lines");
            for (Json line : lines) {
                String data = line.getStr("data");
                System.out.println("  | " + (data == null ? "" : data.stripTrailing()));
            }

            box.stop(false);
            System.out.println("stopped");
            box.remove(true);
            System.out.println("removed");
        } finally {
            cleanup(client, name, rt);
        }
    }

    /** Removes the sandbox if it still exists, then stops the managed helper. */
    static void cleanup(SandboxClient client, String name, ManagedRuntime rt) {
        if (client != null) {
            try {
                client.get(name);
                client.sandbox(name).remove(true);
            } catch (NanosbError e) {
                if (!e.isNotFound()) {
                    System.err.println("cleanup: " + e);
                }
            } catch (Exception e) {
                System.err.println("cleanup: " + e);
            }
        }
        if (rt != null) {
            rt.close();
        }
    }

    static void printLines(String text) {
        if (text == null || text.isEmpty()) {
            return;
        }
        for (String l : text.split("\\r?\\n")) {
            System.out.println("  | " + l);
        }
    }

    static String env(String key, String def) {
        String v = System.getenv(key);
        return v == null || v.isEmpty() ? def : v;
    }
}
