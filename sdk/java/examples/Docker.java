// Docker: create a sandbox with Docker enabled, wait for dockerd, and run
// hello-world inside the microVM.
//
//   mvn -q -f sdk/java/pom.xml compile
//   java -cp sdk/java/target/classes sdk/java/examples/Docker.java [socket]
//
// Endpoint: the first argument, else NANOSB_SOCKET; with neither, the example
// starts its own helper with ManagedRuntime (provisioning it if needed).
// Image: NANOSB_DOCKER_IMAGE (default ghcr.io/nanosandboxai/nanosandbox/claude-docker:5f7d67a).
// Exits 2 when the helper does not advertise the "docker" capability.

import nanosandbox.Json;
import nanosandbox.ManagedRuntime;
import nanosandbox.NanosbError;
import nanosandbox.Sandbox;
import nanosandbox.SandboxClient;

public class Docker {

    static final String LANG = "java";

    public static void main(String[] args) {
        int code;
        try {
            code = run(args);
        } catch (Exception e) {
            System.err.println("error: " + e);
            code = 1;
        }
        if (code == 0) {
            System.out.println("OK");
        }
        System.exit(code);
    }

    static int run(String[] args) throws Exception {
        String socket = args.length > 0 ? args[0] : System.getenv("NANOSB_SOCKET");
        ManagedRuntime rt = null;
        SandboxClient client = null;
        String name = "example-docker-" + LANG + "-" + ProcessHandle.current().pid();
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
            if (!client.supports("docker")) {
                System.out.println("docker capability not advertised by this helper");
                return 2;
            }

            String image = env("NANOSB_DOCKER_IMAGE", "ghcr.io/nanosandboxai/nanosandbox/claude-docker:5f7d67a");
            Json docker = Json.object();
            docker.set("enabled", Json.ofBool(true));
            docker.set("data_size_bytes", Json.ofNumber(4294967296.0));
            Json spec = Json.object();
            spec.set("image", Json.ofString(image));
            spec.set("name", Json.ofString(name));
            spec.set("cpus", Json.ofNumber(2));
            spec.set("memory_mb", Json.ofNumber(3072));
            spec.set("user", Json.ofString("developer"));
            spec.set("home", Json.ofString("/home/developer"));
            spec.set("detached", Json.ofBool(true));
            spec.set("docker", docker);
            Sandbox box = client.create(spec);
            System.out.println("created " + name + " (" + box.state() + ")");

            long start = System.nanoTime();
            while (true) {
                Json info = box.exec("docker", new String[] {"info"});
                long elapsed = (System.nanoTime() - start) / 1_000_000_000L;
                if (info.getInt("exit_code") == 0) {
                    System.out.println("dockerd ready after " + elapsed + " s");
                    break;
                }
                if (elapsed >= 180) {
                    throw new IllegalStateException("dockerd not ready after 180 s: " + info.getStr("stderr"));
                }
                Thread.sleep(3000);
            }

            Json out = box.exec("docker", new String[] {"run", "--rm", "--network", "host", "hello-world"});
            long code = out.getInt("exit_code");
            String stdout = out.getStr("stdout") == null ? "" : out.getStr("stdout");
            System.out.println("docker run exit=" + code);
            printLines(stdout);
            if (code != 0 || !stdout.contains("Hello from Docker!")) {
                throw new IllegalStateException("docker run failed: " + out.getStr("stderr"));
            }

            box.stop(false);
            System.out.println("stopped");
            box.remove(true);
            System.out.println("removed");
            return 0;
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
