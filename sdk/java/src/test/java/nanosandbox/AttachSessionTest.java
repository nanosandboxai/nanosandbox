package nanosandbox;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertThrows;
import static org.junit.jupiter.api.Assertions.assertTrue;

import org.junit.jupiter.api.Test;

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
