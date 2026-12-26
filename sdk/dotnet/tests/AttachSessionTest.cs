using System;

/// <summary>
/// Input and resize on an attach session. The helper sends the console's
/// output whenever there is some, so also between a request and its ack.
/// </summary>
[TestClass]
public class AttachSessionTest {
    private const String OK = "{\"type\":\"ok\",\"version\":\"1\"}";
    private const String EXIT = "{\"type\":\"guest\",\"event\":\"exit\",\"code\":0}";

    private static String Stdout(String data) {
        return "{\"type\":\"guest\",\"event\":\"stdout\",\"data\":\"" + data + "\"}";
    }

    /// The helper answers each request (attach first) with the next answer:
    /// frames separated by newlines.
    private static void WithAttach(String[] answers, Action<AttachSession> check) {
        using (FakeHelper h = new FakeHelper()) {
            foreach (String a in answers) {
                h.pushScript(a);
            }
            AttachSession session = SandboxClient.connect(h.Path()).sandbox("box").attachSession();
            try {
                check(session);
            } finally {
                session.close();
            }
        }
    }

    [TestMethod]
    public void Test_Output_before_an_ack_is_kept() {
        String[] answers = {
            OK + "\n" + Stdout("one"),
            Stdout("two") + "\n" + OK,
            Stdout("three") + "\n" + OK + "\n" + Stdout("four") + "\n" + EXIT,
        };
        WithAttach(answers, session => {
            session.sendInput(new byte[] { (byte) 'x' });
            session.resize(80, 24);
            foreach (String want in new[] { "one", "two", "three", "four" }) {
                Assert.AreEqual(want, session.readEvents()?.str("data"));
            }
            Assert.IsNull(session.readEvents());
            Assert.IsNull(session.readEvents(), "still the end");
        });
    }

    [TestMethod]
    public void Test_An_end_before_an_ack_is_kept() {
        WithAttach(new[] { OK, Stdout("last") + "\n" + EXIT }, session => {
            var e = Assert.ThrowsException<NanosbError>(() => session.sendInput(new byte[] { (byte) 'x' }));
            Assert.AreEqual("transport", e.errorCode);
            Assert.AreEqual("last", session.readEvents()?.str("data"));
            Assert.IsNull(session.readEvents());
            Assert.IsNull(session.readEvents());
            Assert.ThrowsException<NanosbError>(() => session.resize(80, 24));
        });
    }

    [TestMethod, Timeout(10000)]
    public void Test_An_error_that_answers_input_is_thrown() {
        String error = "{\"type\":\"error\",\"code\":\"io\",\"message\":\"no pty\"}";
        WithAttach(new[] { OK, Stdout("kept") + "\n" + error }, session => {
            var e = Assert.ThrowsException<NanosbError>(() => session.resize(80, 24));
            Assert.AreEqual("io", e.errorCode);
            Assert.AreEqual("kept", session.readEvents()?.str("data"));
            // Not read on: the helper sends nothing more and keeps the connection open.
            Assert.IsNull(session.readEvents());
            Assert.IsNull(session.readEvents());
        });
    }

    [TestMethod, Timeout(10000)]
    public void Test_An_error_met_while_reading_ends_the_session() {
        String error = "{\"type\":\"error\",\"code\":\"io\",\"message\":\"gone\"}";
        WithAttach(new[] { OK + "\n" + Stdout("kept") + "\n" + error }, session => {
            Assert.AreEqual("kept", session.readEvents()?.str("data"));
            var e = Assert.ThrowsException<NanosbError>(() => session.readEvents());
            Assert.AreEqual("io", e.errorCode);
            Assert.IsNull(session.readEvents());
            Assert.IsNull(session.readEvents());
        });
    }
}
