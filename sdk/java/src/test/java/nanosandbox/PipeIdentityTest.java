package nanosandbox;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertSame;
import static org.junit.jupiter.api.Assertions.assertThrows;
import static org.junit.jupiter.api.Assertions.assertTrue;

import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.nio.file.AccessDeniedException;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.List;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.Future;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.atomic.AtomicInteger;
import org.junit.jupiter.api.Test;

/**
 * The pinned, cached server identity check (protocol.md section 2.1) with
 * fake pins and checkers (every OS), the checker's line protocol against a
 * stand-in process (every OS), and on Windows the real PowerShell checker
 * against a pipe served by the conformance harness.
 */
class PipeIdentityTest {

    static final String PIPE = "\\\\.\\pipe\\nanosb-0123456789abcdef";

    /** A fake pin whose end the test triggers. */
    static final class FakePin implements PipeIdentity.Pin {
        volatile Runnable onEnd;
        volatile boolean closed;

        @Override
        public void watch(Runnable r) {
            onEnd = r;
        }

        @Override
        public void close() {
            closed = true;
        }

        void end() {
            onEnd.run();
        }
    }

    @Test
    void verifiesOncePerPipeWhilePinned() throws Exception {
        List<FakePin> pins = new ArrayList<>();
        AtomicInteger asks = new AtomicInteger();
        PipeIdentity id = new PipeIdentity(pipe -> {
            FakePin p = new FakePin();
            pins.add(p);
            return p;
        }, pipe -> {
            asks.incrementAndGet();
            return "ok";
        });
        PipeIdentity.Entry a = id.ensure(PIPE);
        PipeIdentity.Entry b = id.ensure(PIPE);
        assertSame(a, b);
        assertTrue(a.isLive());
        assertEquals(1, asks.get());
        assertEquals(1, pins.size());
        assertFalse(pins.get(0).closed);

        // the pin ends (helper exited): uncached, the next dial re-verifies
        pins.get(0).end();
        assertFalse(a.isLive());
        assertTrue(pins.get(0).closed);
        assertEquals(0, id.cached());
        PipeIdentity.Entry c = id.ensure(PIPE);
        assertTrue(c.isLive());
        assertEquals(2, asks.get());
        assertEquals(2, pins.size());

        // another pipe gets its own pin and check
        id.ensure(PIPE.replace("0123", "fedc"));
        assertEquals(3, asks.get());
        assertEquals(2, id.cached());
    }

    @Test
    void concurrentDialsShareOneVerification() throws Exception {
        CountDownLatch release = new CountDownLatch(1);
        AtomicInteger asks = new AtomicInteger();
        PipeIdentity id = new PipeIdentity(pipe -> new FakePin(), pipe -> {
            asks.incrementAndGet();
            try {
                release.await(5, TimeUnit.SECONDS);
            } catch (InterruptedException e) {
                Thread.currentThread().interrupt();
            }
            return "ok";
        });
        ExecutorService pool = Executors.newFixedThreadPool(8);
        try {
            List<Future<PipeIdentity.Entry>> fs = new ArrayList<>();
            for (int i = 0; i < 8; i++) {
                fs.add(pool.submit(() -> id.ensure(PIPE)));
            }
            Thread.sleep(100);
            release.countDown();
            PipeIdentity.Entry first = fs.get(0).get(5, TimeUnit.SECONDS);
            for (Future<PipeIdentity.Entry> f : fs) {
                assertSame(first, f.get(5, TimeUnit.SECONDS));
            }
            assertEquals(1, asks.get());
        } finally {
            pool.shutdownNow();
        }
    }

    @Test
    void denyFailsClosedNamingThePipeAndIsNotCached() throws Exception {
        List<FakePin> pins = new ArrayList<>();
        AtomicInteger asks = new AtomicInteger();
        PipeIdentity id = new PipeIdentity(pipe -> {
            FakePin p = new FakePin();
            pins.add(p);
            return p;
        }, pipe -> {
            asks.incrementAndGet();
            return "deny named pipe " + pipe + " is served by another user (S-1-5-21-1)";
        });
        AccessDeniedException e = assertThrows(AccessDeniedException.class, () -> id.ensure(PIPE));
        assertEquals(PIPE, e.getFile());
        assertTrue(e.getReason().contains("another user"), e.getReason());
        assertTrue(e.getMessage().contains(PIPE), e.getMessage());
        assertTrue(pins.get(0).closed, "the pin of a denied pipe is closed");
        assertEquals(0, id.cached());
        assertThrows(AccessDeniedException.class, () -> id.ensure(PIPE));
        assertEquals(2, asks.get());
    }

    @Test
    void checkerFailureFailsClosed() {
        PipeIdentity id = new PipeIdentity(pipe -> new FakePin(), pipe -> {
            throw PipeIdentity.PowerShellChecker.unavailable(pipe, new IOException("Add-Type is blocked"));
        });
        AccessDeniedException e = assertThrows(AccessDeniedException.class, () -> id.ensure(PIPE));
        assertEquals(PIPE, e.getFile());
        assertTrue(e.getReason().contains("Add-Type is blocked"), e.getReason());
        assertEquals(0, id.cached());

        PipeIdentity garbled = new PipeIdentity(pipe -> new FakePin(), pipe -> "maybe");
        AccessDeniedException g = assertThrows(AccessDeniedException.class, () -> garbled.ensure(PIPE));
        assertTrue(g.getReason().contains("unexpected answer"), g.getReason());
    }

    @Test
    void pinOpenFailurePropagatesAndIsNotCached() {
        PipeIdentity id = new PipeIdentity(pipe -> {
            throw new java.net.SocketException("No such file or directory: named pipe " + pipe);
        }, pipe -> "ok");
        assertThrows(java.net.SocketException.class, () -> id.ensure(PIPE));
        assertEquals(0, id.cached());
    }

    @Test
    void powershellCommandLine() {
        assertEquals(List.of("C:\\Windows\\System32\\WindowsPowerShell\\v1.0\\powershell.exe",
                        "-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-File", "C:\\t\\x.ps1"),
                PipeIdentity.powershellCommand("C:\\Windows", "C:\\t\\x.ps1"));
        assertEquals("D:\\Win\\System32\\WindowsPowerShell\\v1.0\\powershell.exe",
                PipeIdentity.powershellCommand("D:\\Win", "s.ps1").get(0));
        assertEquals("C:\\Windows\\System32\\WindowsPowerShell\\v1.0\\powershell.exe",
                PipeIdentity.powershellCommand(null, "s.ps1").get(0));
    }

    /** A stand-in checker (a Java source program) speaking the same line protocol. */
    private static List<String> fakeChecker(Path dir, String body) throws IOException {
        Path src = dir.resolve("FakeChecker.java");
        Files.writeString(src, "public class FakeChecker { public static void main(String[] a) throws Exception {"
                + body + "} }", StandardCharsets.UTF_8);
        String java = ProcessHandle.current().info().command().orElse("java");
        return List.of(java, src.toString());
    }

    @Test
    void checkerLineProtocol() throws Exception {
        Path dir = Files.createTempDirectory("nanosb-checker-");
        try {
            List<String> cmd = fakeChecker(dir,
                    "var in = new java.io.BufferedReader(new java.io.InputStreamReader(System.in));"
                            + "System.out.println(\"ready\"); System.out.flush(); String l;"
                            + "while ((l = in.readLine()) != null) {"
                            + " System.out.println(l.endsWith(\"good\") ? \"ok\" : \"deny nope \" + l);"
                            + " System.out.flush(); }");
            PipeIdentity.PowerShellChecker c = PipeIdentity.PowerShellChecker.launch(cmd, 60_000);
            try {
                assertEquals("ok", c.question("\\\\.\\pipe\\nanosb-good"));
                assertEquals("deny nope \\\\.\\pipe\\nanosb-bad", c.question("\\\\.\\pipe\\nanosb-bad"));
                assertEquals("ok", c.question("\\\\.\\pipe\\nanosb-also-good"));
            } finally {
                c.destroy();
            }

            // a checker that dies before "ready" reports its stderr
            List<String> broken = fakeChecker(dir,
                    "System.err.println(\"Add-Type: Cannot add type. Constrained language\"); System.exit(1);");
            IOException e = assertThrows(IOException.class,
                    () -> PipeIdentity.PowerShellChecker.launch(broken, 60_000));
            assertTrue(e.getMessage().contains("Constrained language"), e.getMessage());

            // a checker that dies mid-session fails the question
            List<String> oneShot = fakeChecker(dir,
                    "System.out.println(\"ready\"); System.out.flush(); System.in.read(); System.exit(3);");
            PipeIdentity.PowerShellChecker d = PipeIdentity.PowerShellChecker.launch(oneShot, 60_000);
            try {
                assertThrows(IOException.class, () -> d.question("\\\\.\\pipe\\nanosb-x"));
            } finally {
                d.destroy();
            }
        } finally {
            try (var s = Files.walk(dir)) {
                s.sorted(java.util.Comparator.reverseOrder()).forEach(p -> p.toFile().delete());
            }
        }
    }

    /** Windows: the real PowerShell checker against a pipe served by the harness. */
    @Test
    void realCheckerOnWindows() throws Exception {
        org.junit.jupiter.api.Assumptions.assumeTrue(WindowsPipe.isWindows(), "Windows only");
        try (TestHarness h = TestHarness.serve(JsonTest.FAKE_HELPER_SCENARIO)) {
            String pipe = WindowsPipe.pipeName(h.socket);
            assertEquals("ok", PipeIdentity.PowerShellChecker.ask(pipe));
            String missing = PipeIdentity.PowerShellChecker.ask("\\\\.\\pipe\\nanosb-0000000000000000");
            assertTrue(missing.startsWith("deny cannot open"), missing);
            String foreign = PipeIdentity.PowerShellChecker.ask("\\\\.\\pipe\\something-else");
            assertTrue(foreign.startsWith("deny not a nanosandbox pipe name"), foreign);

            // the shared instance pins and caches: a dial after the first is fast
            PipeIdentity.Entry e = PipeIdentity.shared().ensure(pipe);
            assertTrue(e.isLive());
            assertSame(e, PipeIdentity.shared().ensure(pipe));
        }
    }
}
