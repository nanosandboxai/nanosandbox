using System;
using System.Collections.Generic;
using System.IO;
using System.Threading;
using System.Threading.Tasks;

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

    /// A console that prints each input before it is acked and, for every third
    /// input, once more after. "exit" ends it; "end" and "fail" end it, with an
    /// exit or an error, in place of the ack. After a resize to one column it
    /// reads the first byte of what comes, sends an error and hangs up.
    /// `broken` is told what else than the client's end stops it, before the client
    /// sees the end of it.
    private static void EchoConsole(Stream conn, Action<Exception> broken) {
        try {
            Echo(conn);
        } catch (Exception e) when (e is not IOException) {
            broken(e);
        } finally {
            conn.Dispose();
        }
    }

    private static void Echo(Stream conn) {
        using (StreamReader reader = new StreamReader(conn, leaveOpen: true)) {
            int n = 0;
            String line;
            while ((line = reader.ReadLine()) != null) {
                JsonValue req = JsonValue.parse(line);
                String type = req.str("type");
                String data = req.has("data") ? req.str("data") : "";
                String answer = OK + "\n";
                if (type == "hello") {
                    answer = "{\"type\":\"hello_ok\",\"protocol\":\"1.1.0\",\"capabilities\":[\"exec\"]}\n";
                } else if (data == "exit") {
                    answer += EXIT + "\n";
                } else if (data == "end") {
                    answer = EXIT + "\n";
                } else if (data == "fail") {
                    answer = FAILURE + "\n";
                } else if (type == "attach_resize" && req.intVal("cols") == 1) {
                    Write(conn, answer);
                    conn.ReadByte();
                    Write(conn, FAILURE + "\n");
                    return;
                } else if (type == "attach_input") {
                    answer = Stdout(data) + "\n" + OK + "\n" + (n % 3 == 0 ? Stdout(data) + "\n" : "");
                    n++;
                }
                Write(conn, answer);
            }
        }
    }

    private const String FAILURE = "{\"type\":\"error\",\"code\":\"io\",\"message\":\"gone\"}";

    private static void Write(Stream conn, String text) {
        byte[] bytes = System.Text.Encoding.UTF8.GetBytes(text);
        conn.Write(bytes, 0, bytes.Length);
        conn.Flush();
    }

    private static byte[] Bytes(String text) {
        return System.Text.Encoding.UTF8.GetBytes(text);
    }

    /// Runs `check` with a session on an echo console.
    /// A fault of the console itself is what the test fails with, not what came of it.
    private static void WithConsole(Action<AttachSession> check) {
        Exception? broken = null;
        String path = TestEndpoint.TempEndpointPath();
        using (TestEndpoint listener = TestEndpoint.Listen(path)) {
            OnThread(() => {
                while (true) {
                    Stream conn;
                    try { conn = listener.Accept(); } catch { return; }
                    OnThread(() => {
                        try {
                            EchoConsole(conn, e => broken = e);
                        } catch (IOException) {
                            // the client has gone
                        }
                    });
                }
            });
            AttachSession session = SandboxClient.connect(path).sandbox("box").attachSession();
            try {
                check(session);
            } catch (Exception) when (broken != null) {
                // said below
            } finally {
                session.close();
            }
            Assert.IsNull(broken, "the fake helper broke: " + broken);
        }
    }

    /// Reads to the end on a thread of its own.
    private static Task<List<String>> Reader(AttachSession session) {
        Task<List<String>> reader = Task.Factory.StartNew(() => {
            List<String> got = new List<String>();
            for (JsonValue ev = session.readEvents(); ev != null; ev = session.readEvents()) {
                got.Add(ev.str("data"));
            }
            return got;
        }, TaskCreationOptions.LongRunning);
        Thread.Sleep(100); // it waits for a frame now
        return reader;
    }

    /// What `task` threw, or null.
    private static Exception Failure(Task task) {
        try {
            Assert.IsTrue(task.Wait(30000), "the session is stuck");
            return null;
        } catch (AggregateException e) {
            return e.InnerException;
        }
    }

    private static void WantCode(String code, Exception e) {
        Assert.IsInstanceOfType(e, typeof(NanosbError));
        Assert.AreEqual(code, ((NanosbError) e).errorCode, e.Message);
    }

    [TestMethod, Timeout(60000)]
    public void Test_Close_wakes_a_blocked_reader() {
        WithConsole(session => {
            Task reader = Reader(session);
            Assert.IsNull(Failure(OnThread(() => session.close())));
            Assert.IsNotNull(Failure(reader), "the reader got an end, not an error");
        });
    }

    [TestMethod, Timeout(60000)]
    public void Test_The_end_while_reader_and_writer_wait() {
        WithConsole(session => {
            Task reader = Reader(session);
            WantCode("transport", Failure(OnThread(() => session.sendInput(Bytes("end")))));
            Assert.IsNull(Failure(reader));
        });
    }

    [TestMethod, Timeout(60000)]
    public void Test_An_error_while_reader_and_writer_wait() {
        WithConsole(session => {
            Task reader = Reader(session);
            WantCode("io", Failure(OnThread(() => session.sendInput(Bytes("fail")))));
            Assert.IsNull(Failure(reader), "the error was given out twice");
        });
    }

    [TestMethod, Timeout(60000)]
    public void Test_An_error_during_a_send_that_fails_is_not_lost() {
        foreach (bool reads in new[] { false, true }) { // somebody else
            WithConsole(session => {
                Task? reader = reads ? Reader(session) : null;
                session.resize(1, 24);
                byte[] big = Bytes(new String('x', 16 << 20));
                WantCode("io", Failure(OnThread(() => session.sendInput(big))));
                Assert.IsNull(Failure(reader ?? Reader(session)), "the error was given out twice");
            });
        }
    }

    /// The fake helper's connection holds an answer that nobody reads yet, as the
    /// helper's does. Else a fake that answers a client which is still sending waits
    /// for it, and the client for the fake.
    [TestMethod, Timeout(60000)]
    public void Test_The_endpoint_holds_an_answer() {
        String path = TestEndpoint.TempEndpointPath();
        using (TestEndpoint listener = TestEndpoint.Listen(path)) {
            Task<Stream> accepted = Task.Factory.StartNew(listener.Accept, TaskCreationOptions.LongRunning);
            using (Stream client = Conn.dial(path))
            using (Stream server = accepted.Result) {
                // More than the server reads: this one is still sending.
                Task sending = OnThread(() => client.Write(new byte[1 << 20], 0, 1 << 20));
                server.ReadByte();
                Task answer = OnThread(() => Write(server, FAILURE + "\n"));
                Assert.IsTrue(answer.Wait(10000), "the answer waits for a reader");
                Assert.IsFalse(sending.IsCompleted, "all was sent: this shows nothing");
                server.Dispose();
                Assert.IsNotNull(Failure(sending), "the send went on after the hang-up");
                Assert.AreEqual((byte) '{', client.ReadByte(), "the answer went with the server");
            }
        }
    }

    /// A connection whose writes fail and that does not end.
    private sealed class BrokenWrites : Stream {
        private readonly Stream of;
        private readonly Exception error;
        public BrokenWrites(Stream of, Exception error) { this.of = of; this.error = error; }
        public override void Write(byte[] b, int at, int n) { throw error; }
        public override int Read(byte[] b, int at, int n) { return of.Read(b, at, n); }
        public override System.Threading.Tasks.ValueTask<int> ReadAsync(Memory<byte> b, CancellationToken t = default) {
            return of.ReadAsync(b, t);
        }
        protected override void Dispose(bool disposing) { of.Dispose(); }
        public override void Flush() { }
        public override bool CanRead => true;
        public override bool CanSeek => false;
        public override bool CanWrite => true;
        public override long Length => throw new NotSupportedException();
        public override long Position { get => 0; set => throw new NotSupportedException(); }
        public override long Seek(long to, SeekOrigin from) { throw new NotSupportedException(); }
        public override void SetLength(long n) { throw new NotSupportedException(); }
    }

    /// A send fails, and the connection does not end: with and without somebody
    /// who reads. One that fails for another reason fails at once.
    [TestMethod, Timeout(60000)]
    public void Test_A_reason_that_never_comes_is_not_waited_for() {
        var hidden = System.Reflection.BindingFlags.NonPublic | System.Reflection.BindingFlags.Instance;
        foreach (var (error, least) in new (Exception, int)[] {
            (new InvalidOperationException("other"), 0), (new IOException("broken"), 500),
        }) {
            foreach (bool reads in new[] { false, true }) {
                WithConsole(session => {
                    object conn = typeof(AttachSession).GetField("conn", hidden)!.GetValue(session)!;
                    var stream = typeof(Conn).GetField("stream", hidden)!;
                    stream.SetValue(conn, new BrokenWrites((Stream) stream.GetValue(conn)!, error));
                    Task reader = reads ? Reader(session) : Task.CompletedTask;
                    long began = Environment.TickCount64;
                    Assert.AreSame(error, Failure(OnThread(() => session.sendInput(Bytes("x")))));
                    long took = Environment.TickCount64 - began;
                    Assert.IsTrue(took >= least && took < least + 5000, took + " ms");
                    session.close();
                    Assert.AreEqual(reads, Failure(reader) != null);
                });
            }
        }
    }

    /// Also with another writer: no frame of it comes between them.
    [TestMethod, Timeout(60000)]
    public void Test_A_large_input_goes_in_frames() {
        System.Text.StringBuilder text = new System.Text.StringBuilder();
        for (int i = 0; i < 40000; i++) {
            text.Append(i).Append("\U0001F980");
        }
        WithConsole(session => {
            Task<List<String>> reader = Reader(session);
            Task large = OnThread(() => session.sendInput(Bytes(text.ToString())));
            Task other = OnThread(() => {
                for (int i = 0; i < 20; i++) {
                    session.sendInput(Bytes("other"));
                }
            });
            Assert.IsNull(Failure(large));
            Assert.IsNull(Failure(other));
            session.sendInput(Bytes("exit"));
            Assert.IsNull(Failure(reader));
            List<String> frames = new List<String>();
            foreach (String data in reader.Result) {
                if (data != "other" && (frames.Count == 0 || data != frames[frames.Count - 1])) {
                    Assert.IsTrue(Bytes(data).Length <= 64 * 1024, "too long");
                    frames.Add(data);
                }
            }
            Assert.IsTrue(frames.Count > 3, frames.Count + " frames");
            Assert.IsTrue(String.Concat(frames) == text.ToString(), "the input is damaged");
        });
    }

    [TestMethod, Timeout(60000)]
    public void Test_Two_writers() {
        WithConsole(session => {
            Task<List<String>> reader = Reader(session);
            Task Writer(String name) => OnThread(() => {
                for (int i = 0; i < 1000; i++) {
                    session.sendInput(Bytes(name + i));
                }
            });
            Task a = Writer("a");
            Task b = Writer("b");
            Assert.IsNull(Failure(a));
            Assert.IsNull(Failure(b));
            session.sendInput(Bytes("exit"));
            Assert.IsNull(Failure(reader));
            HashSet<String> got = new HashSet<String>(reader.Result);
            for (int i = 0; i < 1000; i++) {
                Assert.IsTrue(got.Contains("a" + i) && got.Contains("b" + i), "lost: " + i);
            }
        });
    }

    private static Task OnThread(Action run) {
        return Task.Factory.StartNew(run, TaskCreationOptions.LongRunning);
    }

    [TestMethod, Timeout(60000)]
    public void Test_One_thread_reads_while_another_writes() {
        const int inputs = 3000;
        WithConsole(session => {
            Task<List<String>> reader = Reader(session);
            Assert.IsNull(Failure(OnThread(() => {
                for (int i = 0; i < inputs; i++) {
                    session.sendInput(Bytes(i.ToString()));
                    if (i % 10 == 0) {
                        session.resize(80, 24);
                    }
                }
                session.sendInput(Bytes("exit"));
            })));
            List<String> want = new List<String>();
            for (int i = 0; i < inputs; i++) {
                want.Add(i.ToString());
                if (i % 3 == 0) {
                    want.Add(i.ToString());
                }
            }
            Assert.IsNull(Failure(reader));
            CollectionAssert.AreEqual(want, reader.Result);
        });
    }
}
