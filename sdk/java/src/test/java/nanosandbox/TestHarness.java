package nanosandbox;

import java.io.BufferedReader;
import java.io.IOException;
import java.io.InputStreamReader;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.concurrent.BlockingQueue;
import java.util.concurrent.LinkedBlockingQueue;
import java.util.concurrent.TimeUnit;

/**
 * A scripted fake helper served by the {@code nanosb-conformance} harness.
 *
 * <p>Java has no named-pipe server API, so on Windows the SDK's tests serve
 * their fake helpers through the harness (which serves named pipes there and
 * Unix sockets elsewhere): the test writes a scenario, the harness replays it
 * and prints {@code READY <endpoint>}. The harness is
 * {@code NANOSB_CONFORMANCE_BIN}, else {@code target/debug/nanosb-conformance}
 * ({@code .exe} on Windows) in the repository.
 */
final class TestHarness implements AutoCloseable {

    final String socket;
    private final Process proc;
    private final Path scenario;

    private TestHarness(Process proc, Path scenario, String socket) {
        this.proc = proc;
        this.scenario = scenario;
        this.socket = socket;
    }

    /** The harness binary, or null when it is not built. */
    static String findBinary() {
        String env = System.getenv("NANOSB_CONFORMANCE_BIN");
        String exe = WindowsPipe.isWindows() ? "nanosb-conformance.exe" : "nanosb-conformance";
        // A relative NANOSB_CONFORMANCE_BIN (as CI sets it) is relative to the
        // repository root or any directory above the working directory
        // (Maven runs the tests in sdk/java).
        Path rel = (env != null && !env.isEmpty())
                ? Path.of(env)
                : Path.of("target", "debug", exe);
        if (rel.isAbsolute()) {
            return Files.exists(rel) ? rel.toString() : null;
        }
        Path d = Path.of("").toAbsolutePath();
        for (int i = 0; i < 8 && d != null; i++) {
            Path c = d.resolve(rel);
            if (Files.exists(c)) {
                return c.toString();
            }
            d = d.getParent();
        }
        return null;
    }

    /** Serves {@code scenarioJson} and waits for the endpoint. */
    static TestHarness serve(String scenarioJson) throws Exception {
        String bin = findBinary();
        if (bin == null) {
            throw new IllegalStateException(
                    "nanosb-conformance not found: build it (cargo build -p nanosb-conformance) "
                            + "or set NANOSB_CONFORMANCE_BIN");
        }
        Path scenario = Files.createTempFile("nanosb-java-scenario-", ".json");
        Files.writeString(scenario, scenarioJson, StandardCharsets.UTF_8);
        Process proc = new ProcessBuilder(bin, "serve", "--scenario", scenario.toString())
                .redirectError(ProcessBuilder.Redirect.INHERIT)
                .start();
        BlockingQueue<String> lines = new LinkedBlockingQueue<>();
        Thread t = new Thread(() -> {
            try (BufferedReader r = new BufferedReader(
                    new InputStreamReader(proc.getInputStream(), StandardCharsets.UTF_8))) {
                String line;
                while ((line = r.readLine()) != null) {
                    lines.add(line);
                }
            } catch (IOException ignored) {
                // process died
            }
        });
        t.setDaemon(true);
        t.start();
        String line = lines.poll(15, TimeUnit.SECONDS);
        if (line == null || !line.startsWith("READY ")) {
            proc.destroyForcibly();
            Files.deleteIfExists(scenario);
            throw new IOException("harness did not print READY: " + line);
        }
        return new TestHarness(proc, scenario, line.substring("READY ".length()).trim());
    }

    @Override
    public void close() throws IOException {
        proc.destroy();
        try {
            proc.waitFor(5, TimeUnit.SECONDS);
        } catch (InterruptedException e) {
            Thread.currentThread().interrupt();
        }
        // A terminated harness cannot remove its endpoint file (Windows).
        Files.deleteIfExists(Path.of(socket));
        Files.deleteIfExists(scenario);
    }
}
