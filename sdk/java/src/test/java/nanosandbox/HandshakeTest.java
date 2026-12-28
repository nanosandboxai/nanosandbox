package nanosandbox;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertThrows;
import static org.junit.jupiter.api.Assertions.assertTrue;

import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.nio.ByteBuffer;
import java.nio.charset.StandardCharsets;
import org.junit.jupiter.api.Test;

/** The hello handshake (protocol.md section 3), over an in-memory transport on every OS. */
class HandshakeTest {

    /** Replies with one scripted line and records what the client writes. */
    static class ScriptedTransport implements Connection.Transport {
        final ByteArrayOutputStream written = new ByteArrayOutputStream();
        private final ByteBuffer reply;
        boolean closed;

        ScriptedTransport(String replyLine) {
            this.reply = ByteBuffer.wrap((replyLine + "\n").getBytes(StandardCharsets.UTF_8));
        }

        @Override
        public int read(ByteBuffer dst) {
            if (!reply.hasRemaining()) {
                return -1;
            }
            int n = Math.min(dst.remaining(), reply.remaining());
            for (int i = 0; i < n; i++) {
                dst.put(reply.get());
            }
            return n;
        }

        @Override
        public void write(ByteBuffer src) throws IOException {
            while (src.hasRemaining()) {
                written.write(src.get());
            }
        }

        @Override
        public void close() {
            closed = true;
        }
    }

    private static String helloOk(String protocol) {
        return "{\"type\":\"hello_ok\",\"protocol\":\"" + protocol + "\",\"helper_version\":\"0.3.0\","
                + "\"capabilities\":[\"lifecycle\",\"docker\",\"some_future_cap\"]}";
    }

    @Test
    void helloOffersOneZeroToOneOne() throws Exception {
        ScriptedTransport t = new ScriptedTransport(helloOk("1.1.0"));
        try (Connection c = new Connection("unused")) {
            c.open(t);
        }
        String sent = t.written.toString(StandardCharsets.UTF_8);
        assertTrue(sent.endsWith("\n"), sent);
        Json hello = Json.parse(sent.trim());
        assertEquals("hello", hello.getStr("type"));
        assertEquals("nanosandbox-java", hello.getStr("client"));
        assertEquals("1.0.0", hello.getStr("protocol_min"));
        assertEquals("1.1.0", hello.getStr("protocol_max"));
        assertEquals(ManagedRuntime.SDK_VERSION, hello.getStr("sdk_version"));
        assertTrue(hello.getBool("accept_unknown_capabilities"), sent);
    }

    @Test
    void acceptsOneOneZero() throws Exception {
        try (Connection c = new Connection("unused")) {
            c.open(new ScriptedTransport(helloOk("1.1.0")));
            assertEquals("1.1.0", c.protocol());
            // unknown capabilities are tolerated
            assertTrue(c.capabilities().contains("some_future_cap"));
            assertTrue(c.capabilities().contains("lifecycle"));
        }
    }

    @Test
    void acceptsOneZeroZero() throws Exception {
        try (Connection c = new Connection("unused")) {
            c.open(new ScriptedTransport(helloOk("1.0.0")));
            assertEquals("1.0.0", c.protocol());
        }
    }

    @Test
    void rejectsOtherVersions() {
        for (String v : new String[] {"2.0.0", "0.9.0", "1.2.0", "1.0"}) {
            ScriptedTransport t = new ScriptedTransport(helloOk(v));
            Connection c = new Connection("unused");
            NanosbError e = assertThrows(NanosbError.class, () -> c.open(t), v);
            assertEquals("incompatible_version", e.code(), v);
            assertTrue(t.closed, "connection closed after a failed handshake");
        }
    }

    /** Frames are UTF-8 text cut anywhere: a character can be split between two reads. */
    @Test
    void aCharacterSplitBetweenTwoReadsIsKept() throws Exception {
        String hello = helloOk("1.1.0") + "\n";
        // One frame of 24 KB; whatever a read's size, one of these two offsets
        // puts two-byte characters across its end.
        for (String pad : new String[] {"", "a"}) {
            String content = pad + "\u00e9".repeat(12 * 1024) + "\u20ac\ud83d\ude00";
            String frame = "{\"type\":\"fs_content\",\"content\":\"" + content + "\"}";
            try (Connection c = new Connection("unused")) {
                c.open(new ScriptedTransport(hello + frame + "\n" + "{\"type\":\"ok\"}"));
                assertEquals(content, c.recv().getStr("content"));
                assertEquals("ok", c.recv().getStr("type"), "the next frame is whole");
            }
        }
    }

    @Test
    void handshakeErrorFrameIsTyped() {
        ScriptedTransport t = new ScriptedTransport(
                "{\"type\":\"error\",\"code\":\"incompatible_version\",\"message\":\"no overlap\"}");
        NanosbError e = assertThrows(NanosbError.class, () -> new Connection("unused").open(t));
        assertEquals("incompatible_version", e.code());
    }
}
