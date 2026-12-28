package nanosandbox;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertThrows;
import static org.junit.jupiter.api.Assertions.assertTrue;

import java.io.IOException;
import java.nio.ByteBuffer;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.atomic.AtomicBoolean;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.Timeout;

/**
 * Input and resize on an attach session, over an in-memory transport on every
 * OS. The helper sends the console's output whenever there is some, so also
 * between a request and its ack.
 */
class AttachSessionTest {

    private static final String HELLO =
            "{\"type\":\"hello_ok\",\"protocol\":\"1.1.0\",\"capabilities\":[\"exec\"]}";
    private static final String OK = "{\"type\":\"ok\",\"version\":\"1\"}";
    private static final String EXIT = "{\"type\":\"guest\",\"event\":\"exit\",\"code\":0}";

    private static String stdout(String data) {
        return "{\"type\":\"guest\",\"event\":\"stdout\",\"data\":\"" + data + "\"}";
    }

    /** An attached session (its attach is acked) that then receives {@code frames}. */
    private static Sandbox.AttachSession attached(String... frames) throws Exception {
        Connection conn = new Connection("unused");
        conn.open(new HandshakeTest.ScriptedTransport(HELLO + "\n" + String.join("\n", frames)));
        return new Sandbox.AttachSession(conn);
    }

    @Test
    void outputBeforeAnAckIsKept() throws Exception {
        try (Sandbox.AttachSession s = attached(stdout("one"), stdout("two"), OK,
                stdout("three"), OK, stdout("four"), EXIT)) {
            s.sendInput("x");
            s.resize(80, 24);
            for (String want : new String[] {"one", "two", "three", "four"}) {
                assertEquals(want, s.readEvents().getStr("data"));
            }
            assertTrue(s.readEvents().isNull());
            assertTrue(s.readEvents().isNull(), "still the end");
        }
    }

    @Test
    void aLargeInputGoesInFrames() throws Exception {
        StringBuilder text = new StringBuilder();
        for (int i = 0; i < 40000; i++) {
            text.append(i).append("\uD83E\uDD80");
        }
        String acks = String.join("\n", java.util.Collections.nCopies(60, OK));
        HandshakeTest.ScriptedTransport helper = new HandshakeTest.ScriptedTransport(HELLO + "\n" + acks);
        Connection conn = new Connection("unused");
        conn.open(helper);
        try (Sandbox.AttachSession s = new Sandbox.AttachSession(conn)) {
            s.sendInput(text.toString());
            s.sendInput("");
        }
        java.util.List<String> sent = new java.util.ArrayList<>();
        for (String line : helper.written.toString(java.nio.charset.StandardCharsets.UTF_8).split("\n")) {
            Json req = Json.parse(line);
            if ("attach_input".equals(req.getStr("type"))) {
                sent.add(req.getStr("data"));
            }
        }
        assertEquals("", sent.remove(sent.size() - 1), "an empty input is a frame");
        assertTrue(sent.size() > 3, sent.size() + " frames");
        for (String data : sent) {
            assertTrue(data.getBytes(java.nio.charset.StandardCharsets.UTF_8).length <= 64 * 1024);
        }
        assertTrue(String.join("", sent).equals(text.toString()), "the input is damaged");
    }

    @Test
    void anEndBeforeAnAckIsKept() throws Exception {
        try (Sandbox.AttachSession s = attached(stdout("last"), EXIT)) {
            NanosbError e = assertThrows(NanosbError.class, () -> s.sendInput("x"));
            assertEquals("transport", e.code());
            assertEquals("last", s.readEvents().getStr("data"));
            assertTrue(s.readEvents().isNull());
            assertTrue(s.readEvents().isNull());
            assertThrows(NanosbError.class, () -> s.resize(80, 24));
        }
    }

    @Test
    void anErrorThatAnswersInputIsThrown() throws Exception {
        try (Sandbox.AttachSession s = attached(stdout("kept"),
                "{\"type\":\"error\",\"code\":\"io\",\"message\":\"no pty\"}")) {
            NanosbError e = assertThrows(NanosbError.class, () -> s.resize(80, 24));
            assertEquals("io", e.code());
            assertEquals("kept", s.readEvents().getStr("data"));
            // Not read on: the helper sends nothing more (here, the transport ends).
            assertTrue(s.readEvents().isNull());
            assertTrue(s.readEvents().isNull());
        }
    }

    /** The helper has hung up, with or without a word. */
    @Test
    void anErrorBeforeASendThatFailsIsNotLost() throws Exception {
        String error = "{\"type\":\"error\",\"code\":\"io\",\"message\":\"gone\"}";
        for (boolean said : new boolean[] {true, false}) {
            String frames = HELLO + "\n" + stdout("kept") + (said ? "\n" + error : "");
            Connection conn = new Connection("unused");
            conn.open(new HandshakeTest.ScriptedTransport(frames) {
                @Override
                public void write(ByteBuffer src) throws IOException {
                    if (written.size() > 0) {
                        throw new IOException("Broken pipe");
                    }
                    super.write(src);
                }
            });
            try (Sandbox.AttachSession s = new Sandbox.AttachSession(conn)) {
                if (said) {
                    assertEquals("io", assertThrows(NanosbError.class, () -> s.sendInput("x")).code());
                } else {
                    assertEquals("Broken pipe", assertThrows(IOException.class, () -> s.sendInput("x")).getMessage());
                }
                assertEquals("kept", s.readEvents().getStr("data"));
                if (said) {
                    assertTrue(s.readEvents().isNull(), "the error was given out twice");
                }
            }
        }
    }

    /** A send fails, and the connection does not end. */
    @Test
    @Timeout(20)
    void aReasonThatNeverComesIsNotWaitedFor() throws Exception {
        CountDownLatch closing = new CountDownLatch(1);
        Connection conn = new Connection("unused");
        conn.open(new HandshakeTest.ScriptedTransport(HELLO) {
            @Override
            public int read(ByteBuffer dst) {
                int n = super.read(dst);
                if (n < 0) {
                    try {
                        closing.await();
                    } catch (InterruptedException e) {
                        Thread.currentThread().interrupt();
                    }
                }
                return n;
            }

            @Override
            public void write(ByteBuffer src) throws IOException {
                if (written.size() > 0) {
                    throw new IOException("Broken pipe");
                }
                super.write(src);
            }

            @Override
            public void close() {
                super.close();
                closing.countDown();
            }
        });
        try (Sandbox.AttachSession s = new Sandbox.AttachSession(conn)) {
            assertEquals("Broken pipe", assertThrows(IOException.class, () -> s.sendInput("x")).getMessage());
        }
    }

    /**
     * The same on a real connection, on Windows a named pipe: a read waits in the
     * system there, and closing the channel from another thread has to end it.
     */
    @Test
    @Timeout(60)
    void aReasonThatNeverComesIsNotWaitedForOnARealConnection() throws Exception {
        String scenario = """
                {"id": "silent", "description": "acks the attach, then waits", "capabilities": ["exec"],
                 "steps": [
                   {"expect": {"type": "attach"}, "respond": {"type": "ok", "version": "1.0.0"}},
                   {"expect": {"type": "attach_input"}, "respond": {"type": "ok", "version": "1.0.0"}}
                 ], "assert": {}}
                """;
        try (TestHarness harness = TestHarness.serve(scenario)) {
            Connection.Transport real = Connection.dial(harness.socket);
            AtomicBoolean broken = new AtomicBoolean();
            Connection conn = new Connection(harness.socket);
            conn.open(new Connection.Transport() {
                @Override
                public int read(ByteBuffer dst) throws IOException {
                    return real.read(dst);
                }

                @Override
                public void write(ByteBuffer src) throws IOException {
                    if (broken.get()) {
                        throw new IOException("Broken pipe");
                    }
                    real.write(src);
                }

                @Override
                public void close() {
                    real.close();
                }
            });
            Json attach = Json.object();
            attach.set("type", Json.ofString("attach"));
            attach.set("name", Json.ofString("box"));
            assertEquals("ok", conn.call(attach).getStr("type"));
            broken.set(true);
            try (Sandbox.AttachSession s = new Sandbox.AttachSession(conn)) {
                long began = System.nanoTime();
                assertEquals("Broken pipe", assertThrows(IOException.class, () -> s.sendInput("x")).getMessage());
                long ms = (System.nanoTime() - began) / 1_000_000;
                assertTrue(ms >= 900 && ms < 10_000, ms + " ms");
            }
        }
    }

    @Test
    void anErrorMetWhileReadingEndsTheSession() throws Exception {
        try (Sandbox.AttachSession s = attached(stdout("kept"),
                "{\"type\":\"error\",\"code\":\"io\",\"message\":\"gone\"}")) {
            assertEquals("kept", s.readEvents().getStr("data"));
            assertEquals("io", assertThrows(NanosbError.class, s::readEvents).code());
            assertTrue(s.readEvents().isNull());
            assertTrue(s.readEvents().isNull());
        }
    }
}
