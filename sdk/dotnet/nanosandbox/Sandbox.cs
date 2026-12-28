// Sandbox.cs — the sandbox handle: lifecycle, exec, filesystem, observability,
// volumes, secrets and snapshots. Streaming verbs hold one connection for the
// stream: an opening `ok` ack, then frames until the terminal frame
// (`guest exit/error` or `event done`).

using System.Collections.Generic;
using System.Text;
using System.Threading;
using System;

/// A handle bound to one named sandbox.
public class Sandbox {
    private SandboxClient client;
    private String name;

    public Sandbox(SandboxClient client, String name) {
        this.client = client;
        this.name = name;
    }

    public String getName() {
        return name;
    }

    // Lifecycle ---------------------------------------------------------

    public void start() {
        client.call(verb("start"));
    }

    /// Start the stopped sandbox with `env`. The values of its environment are
    /// saved nowhere: what the helper can't find again is named in the
    /// `invalid_state` error of `start()`, and has to be given here.
    public void start(IDictionary<String, String> env) {
        startWith("start", env);
    }

    private void startWith(String type, IDictionary<String, String> env) {
        if (!client.supports("start_env")) {
            throw new NanosbError("unsupported", "this helper would start the sandbox without the environment it is given; update the runtime");
        }
        JsonValue vars = JsonValue.makeObject();
        foreach (KeyValuePair<String, String> v in env) {
            vars.put(v.Key, JsonValue.of(v.Value));
        }
        JsonValue req = verb(type);
        req.put("env", vars);
        client.call(req);
    }

    public void stop(bool force) {
        JsonValue req = verb("stop");
        req.put("force", JsonValue.of(force));
        client.call(req);
    }

    public void kill() {
        client.call(verb("kill"));
    }

    public void remove(bool force) {
        JsonValue req = verb("remove");
        req.put("force", JsonValue.of(force));
        client.call(req);
    }

    public void drain() {
        client.call(verb("drain"));
    }

    public void touch() {
        client.call(verb("touch"));
    }

    public void pause() {
        client.call(verb("pause"));
    }

    public void resume() {
        client.call(verb("resume"));
    }

    public void modify(JsonValue spec) {
        JsonValue req = verb("modify");
        req.put("spec", spec);
        client.call(req);
    }

    public JsonValue state() {
        return client.call(verb("status"));
    }

    public void killWith(int signal) {
        JsonValue req = verb("kill");
        req.put("signal", JsonValue.of((long) signal));
        client.call(req);
    }

    public void restart() {
        client.call(verb("restart"));
    }

    /// `restart()` of a stopped sandbox, `env` as for `start`.
    public void restart(IDictionary<String, String> env) {
        startWith("restart", env);
    }

    /// Block until the sandbox reaches a terminal state, returning the exit
    /// code, exit timestamp (ms) and state. `timeout` bounds the wait; null
    /// waits indefinitely. An `error` response throws `NanosbError`.
    public WaitResult wait(TimeSpan? timeout) {
        JsonValue req = verb("wait");
        if (timeout != null) {
            req.put("timeout_secs", JsonValue.of((long) timeout.Value.TotalSeconds));
        }
        JsonValue resp = client.call(req);
        return new WaitResult(
            (int) resp.intVal("exit_code"),
            (ulong) resp.intVal("exited_at_ms"),
            resp.str("state")
        );
    }

    /// Block until the sandbox stops, bounded by `timeout`. Delegates to `wait`.
    public void waitUntilStopped(TimeSpan timeout) {
        wait(timeout);
    }

    // Execution ---------------------------------------------------------

    public JsonValue exec(String command, List<String> args) {
        JsonValue req = JsonValue.makeObject();
        req.put("command", JsonValue.of(command));
        req.put("args", JsonValue.makeArray());
        if (args != null) {
            for (int i = 0; i < args.Count; i++) {
                req.get("args").add(JsonValue.of(args[i]));
            }
        }
        return execWith(req);
    }

    public JsonValue execWith(JsonValue request) {
        JsonValue req = cloneObject(request);
        req.put("type", JsonValue.of("exec"));
        req.put("name", JsonValue.of(name));
        if (!req.has("args")) {
            req.put("args", JsonValue.makeArray());
        }
        return client.call(req);
    }

    public JsonValue shell(String script) {
        JsonValue req = verb("shell");
        req.put("script", JsonValue.of(script));
        return client.call(req);
    }

    /// Streamed exec: opening `ok`, then guest frames until `exit`/`error`.
    /// Returns the exit code.
    public int execStream(JsonValue request, System.Action<JsonValue> onEvent) {
        JsonValue req = cloneObject(request);
        req.put("type", JsonValue.of("exec_stream"));
        req.put("name", JsonValue.of(name));
        if (!req.has("args")) {
            req.put("args", JsonValue.makeArray());
        }
        int code = -1;
        Conn conn = new Conn(client.getSocketPath());
        try {
            conn.send(req);
            JsonValue ack = conn.recv();
            if (ack.str("type").Equals("error")) {
                throw new NanosbError(ack.str("code"), ack.str("message"));
            }
            while (true) {
                JsonValue resp = conn.nextFrame();
                if (!resp.str("type").Equals("guest")) {
                    continue;
                }
                String ev = resp.str("event");
                if (ev.Equals("exit")) {
                    code = (int) resp.intVal("code");
                    onEvent(resp);
                    break;
                }
                if (ev.Equals("error")) {
                    onEvent(resp);
                    throw new NanosbError("internal", resp.str("message"));
                }
                onEvent(resp);
            }
        } finally {
            conn.close();
        }
        return code;
    }

    /// Attach to the console; delivers guest events until `exit`/`error`.
    public void attach(System.Action<JsonValue> onEvent) {
        Conn conn = new Conn(client.getSocketPath());
        try {
            conn.send(verb("attach"));
            JsonValue ack = conn.recv();
            if (ack.str("type").Equals("error")) {
                throw new NanosbError(ack.str("code"), ack.str("message"));
            }
            while (true) {
                JsonValue resp = conn.nextFrame();
                if (!resp.str("type").Equals("guest")) {
                    continue;
                }
                onEvent(resp);
                String ev = resp.str("event");
                if (ev.Equals("exit") || ev.Equals("error")) {
                    break;
                }
            }
        } finally {
            conn.close();
        }
    }

    /// A live attach session: drive console input/resize and read guest events.
    public AttachSession attachSession() {
        Conn conn = new Conn(client.getSocketPath());
        conn.send(verb("attach"));
        JsonValue ack = conn.recv();
        if (ack.str("type").Equals("error")) {
            conn.close();
            throw new NanosbError(ack.str("code"), ack.str("message"));
        }
        return new AttachSession(conn);
    }

    // Observability -----------------------------------------------------

    public JsonValue metrics() {
        return client.call(verb("metrics"));
    }

    public void metricsStream(int intervalMs, System.Action<JsonValue> onSample) {
        JsonValue req = verb("metrics_stream");
        req.put("interval_ms", JsonValue.of((long) intervalMs));
        Conn conn = new Conn(client.getSocketPath());
        try {
            conn.send(req);
            JsonValue ack = conn.recv();
            if (ack.str("type").Equals("error")) {
                throw new NanosbError(ack.str("code"), ack.str("message"));
            }
            while (true) {
                JsonValue resp = conn.nextFrame();
                if (!resp.str("type").Equals("event")) {
                    continue;
                }
                String ev = resp.str("event");
                if (ev.Equals("done")) {
                    break;
                }
                if (ev.Equals("metrics")) {
                    onSample(resp);
                }
            }
        } finally {
            conn.close();
        }
    }

    public JsonValue logsWith(int tail, int cursor, String source) {
        JsonValue req = verb("logs");
        req.put("follow", JsonValue.of(false));
        if (tail >= 0) {
            req.put("tail", JsonValue.of((long) tail));
        }
        if (cursor >= 0) {
            req.put("cursor", JsonValue.of((long) cursor));
        }
        if (source != null) {
            req.put("source", JsonValue.of(source));
        }
        return client.call(req);
    }

    public void logsFollowWith(System.Action<JsonValue> onLine, int tail, int cursor, String source) {
        JsonValue req = verb("logs");
        req.put("follow", JsonValue.of(true));
        if (tail >= 0) {
            req.put("tail", JsonValue.of((long) tail));
        }
        if (cursor >= 0) {
            req.put("cursor", JsonValue.of((long) cursor));
        }
        if (source != null) {
            req.put("source", JsonValue.of(source));
        }
        Conn conn = new Conn(client.getSocketPath());
        try {
            conn.send(req);
            JsonValue ack = conn.recv();
            if (ack.str("type").Equals("error")) {
                throw new NanosbError(ack.str("code"), ack.str("message"));
            }
            while (true) {
                JsonValue resp = conn.nextFrame();
                if (!resp.str("type").Equals("event")) {
                    continue;
                }
                String ev = resp.str("event");
                if (ev.Equals("done")) {
                    break;
                }
                if (ev.Equals("log")) {
                    onLine(resp);
                }
            }
        } finally {
            conn.close();
        }
    }

    // Filesystem --------------------------------------------------------

    public byte[] fsRead(String path) {
        JsonValue req = verb("fs_read");
        req.put("path", JsonValue.of(path));
        JsonValue resp = client.call(req);
        return unb64(resp.str("data_base64"));
    }

    public String fsReadToString(String path) {
        JsonValue req = verb("fs_read_to_string");
        req.put("path", JsonValue.of(path));
        JsonValue resp = client.call(req);
        return resp.str("content");
    }

    public void fsWrite(String path, byte[] data, bool append) {
        JsonValue req = verb("fs_write");
        req.put("path", JsonValue.of(path));
        req.put("data_base64", JsonValue.of(b64(data)));
        req.put("append", JsonValue.of(append));
        client.call(req);
    }

    public void fsWriteStream(String path, byte[] data, int chunkSize) {
        Conn conn = new Conn(client.getSocketPath());
        try {
            JsonValue req = verb("fs_write_stream");
            req.put("path", JsonValue.of(path));
            conn.send(req);
            JsonValue ack = conn.recv();
            if (ack.str("type").Equals("error")) {
                throw new NanosbError(ack.str("code"), ack.str("message"));
            }
            if (chunkSize < 1) {
                chunkSize = 1;
            }
            List<byte[]> chunks = new List<byte[]>();
            for (int i = 0; i < data.Length; i += chunkSize) {
                int len = Math.Min(chunkSize, data.Length - i);
                byte[] chunk = new byte[len];
                for (int j = 0; j < len; j++) {
                    chunk[j] = data[i + j];
                }
                chunks.Add(chunk);
            }
            if (chunks.Count == 0) {
                chunks.Add(new byte[0]);
            }
            for (int i = 0; i < chunks.Count; i++) {
                JsonValue body = JsonValue.makeObject();
                body.put("type", JsonValue.of("fs_data"));
                body.put("data_base64", JsonValue.of(b64(chunks[i])));
                body.put("eof", JsonValue.of(i == chunks.Count - 1));
                conn.call(body);
            }
        } finally {
            conn.close();
        }
    }

    public List<JsonValue> fsList(String path) {
        JsonValue req = verb("fs_list");
        req.put("path", JsonValue.of(path));
        JsonValue resp = client.call(req);
        return resp.get("entries").arrayValue;
    }

    public JsonValue fsStat(String path) {
        JsonValue req = verb("fs_stat");
        req.put("path", JsonValue.of(path));
        return client.call(req);
    }

    public bool fsExists(String path) {
        JsonValue req = verb("fs_exists");
        req.put("path", JsonValue.of(path));
        JsonValue resp = client.call(req);
        return resp.boolVal("exists");
    }

    public void fsMkdir(String path, bool recursive) {
        JsonValue req = verb("fs_mkdir");
        req.put("path", JsonValue.of(path));
        req.put("recursive", JsonValue.of(recursive));
        client.call(req);
    }

    public void fsRemove(String path) {
        JsonValue req = verb("fs_remove");
        req.put("path", JsonValue.of(path));
        client.call(req);
    }

    public void fsRemoveDir(String path, bool recursive) {
        JsonValue req = verb("fs_remove_dir");
        req.put("path", JsonValue.of(path));
        req.put("recursive", JsonValue.of(recursive));
        client.call(req);
    }

    public void fsCopy(String from, String to) {
        JsonValue req = verb("fs_copy");
        req.put("from", JsonValue.of(from));
        req.put("to", JsonValue.of(to));
        client.call(req);
    }

    public void fsRename(String from, String to) {
        JsonValue req = verb("fs_rename");
        req.put("from", JsonValue.of(from));
        req.put("to", JsonValue.of(to));
        client.call(req);
    }

    public void fsCopyFromHost(String hostPath, String guestPath) {
        JsonValue req = verb("fs_copy_from_host");
        req.put("host_path", JsonValue.of(hostPath));
        req.put("guest_path", JsonValue.of(guestPath));
        client.call(req);
    }

    public void fsCopyToHost(String guestPath, String hostPath) {
        JsonValue req = verb("fs_copy_to_host");
        req.put("host_path", JsonValue.of(hostPath));
        req.put("guest_path", JsonValue.of(guestPath));
        client.call(req);
    }

    // Volumes / secrets / snapshots -------------------------------------

    /// Create a volume; without `dir` (null) the runtime chooses its folder.
    public JsonValue volumeCreate(String volumeName, String dir) {
        JsonValue req = verb("volume_create");
        JsonValue vol = JsonValue.makeObject();
        vol.put("name", JsonValue.of(volumeName));
        if (dir != null) {
            vol.put("dir", JsonValue.of(dir));
        }
        req.put("volume", vol);
        return client.call(req);
    }

    public List<JsonValue> volumeList() {
        JsonValue resp = client.call(verb("volume_list"));
        return resp.get("volumes").arrayValue;
    }

    public JsonValue volumeGet(String volume) {
        JsonValue req = verb("volume_get");
        req.put("volume", JsonValue.of(volume));
        return client.call(req);
    }

    public void volumeRemove(String volume) {
        JsonValue req = verb("volume_remove");
        req.put("volume", JsonValue.of(volume));
        client.call(req);
    }

    public void mountAdd(JsonValue mount) {
        JsonValue req = verb("mount_add");
        req.put("mount", mount);
        client.call(req);
    }

    public void secretSet(String key, String value) {
        JsonValue req = verb("secret_set");
        req.put("key", JsonValue.of(key));
        req.put("value", JsonValue.of(value));
        client.call(req);
    }

    public List<JsonValue> secretList() {
        JsonValue resp = client.call(verb("secret_list"));
        return resp.get("secrets").arrayValue;
    }

    public void secretRemove(String key) {
        JsonValue req = verb("secret_remove");
        req.put("key", JsonValue.of(key));
        client.call(req);
    }

    public JsonValue snapshotCreate(String dest) {
        JsonValue req = verb("snapshot_create");
        if (dest != null) {
            req.put("dest", JsonValue.of(dest));
        }
        req.put("include_memory", JsonValue.of(false));
        return client.call(req);
    }

    public void snapshotRestore(String snapshot, String targetName) {
        JsonValue req = JsonValue.makeObject();
        req.put("type", JsonValue.of("snapshot_restore"));
        req.put("snapshot", JsonValue.of(snapshot));
        req.put("name", JsonValue.of(targetName));
        client.call(req);
    }

    public void snapshotFork(String snapshot, String targetName) {
        JsonValue req = JsonValue.makeObject();
        req.put("type", JsonValue.of("snapshot_fork"));
        req.put("snapshot", JsonValue.of(snapshot));
        req.put("name", JsonValue.of(targetName));
        client.call(req);
    }

    public void snapshotRemove(String snapshot) {
        JsonValue req = JsonValue.makeObject();
        req.put("type", JsonValue.of("snapshot_remove"));
        req.put("snapshot", JsonValue.of(snapshot));
        client.call(req);
    }

    // Helpers -----------------------------------------------------------

    private JsonValue verb(String type) {
        JsonValue req = JsonValue.makeObject();
        req.put("type", JsonValue.of(type));
        req.put("name", JsonValue.of(name));
        return req;
    }

    private static JsonValue cloneObject(JsonValue src) {
        JsonValue result = JsonValue.makeObject();
        foreach (String key in src.objectValue.Keys) {
            result.put(key, src.get(key));
        }
        return result;
    }

    private static String b64(byte[] data) {
        return Base64Codec.encode(data);
    }

    private static byte[] unb64(String text) {
        return Base64Codec.decode(text);
    }
}

/// The terminal result of a `wait`: exit code, exit timestamp (ms) and state.
public sealed record WaitResult(int ExitCode, ulong ExitedAtMs, String State);

/// A live attach session: drive console input/resize and read guest events on
/// the same connection. `readEvents` returns null once the stream ends.
///
/// One thread can read while another writes. Whoever waits reads the
/// connection, one at a time, and hands each frame to where it belongs.
public class AttachSession {
    private Conn conn;
    /// Requests go out in the order they are counted.
    private readonly object sending = new object();
    /// Guards everything below; pulsed when a frame has come or the connection
    /// can be read.
    private readonly object gate = new object();
    /// Someone reads the connection.
    private bool reading;
    /// Guest events not yet given out by `readEvents`.
    private Queue<JsonValue> pending;
    private bool ended;
    private long sent;
    /// Requests acked (acks come in request order).
    private long acked;
    /// The `error` frame that ended the stream, until it is thrown: by the
    /// request that waited for its ack, else by `readEvents`.
    private NanosbError failure;
    private bool answersRequest;

    /// Held for a whole input: no other comes between its frames.
    private readonly object typing = new object();
    /// The most of a text in one `attach_input` frame, 64 KiB at most: the
    /// helper refuses a frame that is too long.
    private const int InputChunk = 16 * 1024;
    /// How long what the helper said before it hung up is waited for: it is
    /// there already, or never comes.
    private const int HangUpWaitMs = 1000;

    public AttachSession(Conn conn) {
        this.conn = conn;
        this.pending = new Queue<JsonValue>();
    }

    public void sendInput(byte[] data) {
        String text = new String(conn.utf8Codec().GetChars(data));
        lock (typing) {
            int at = 0;
            do {
                int end = Math.Min(at + InputChunk, text.Length);
                // Not between the halves of a character.
                if (end < text.Length && Char.IsLowSurrogate(text[end])) {
                    end--;
                }
                JsonValue req = JsonValue.makeObject();
                req.put("type", JsonValue.of("attach_input"));
                req.put("data", JsonValue.of(text.Substring(at, end - at)));
                control(req);
                at = end;
            } while (at < text.Length);
        }
    }

    public void resize(int cols, int rows) {
        JsonValue req = JsonValue.makeObject();
        req.put("type", JsonValue.of("attach_resize"));
        req.put("cols", JsonValue.of((long) cols));
        req.put("rows", JsonValue.of((long) rows));
        control(req);
    }

    /// Sends `req` and waits for its ack. The helper sends console output
    /// whenever there is some, so also before the ack: it is kept for
    /// `readEvents`.
    private void control(JsonValue req) {
        long request = sendRequest(req);
        lock (gate) {
            waitFor(() => acked >= request);
            if (acked >= request) {
                return;
            }
            if (failure != null && answersRequest) {
                throw takeFailure();
            }
            throw endedError();
        }
    }

    /// Sends `req` and returns its number.
    private long sendRequest(JsonValue req) {
        lock (sending) {
            long request;
            lock (gate) {
                if (ended) {
                    throw endedError();
                }
                request = ++sent;
            }
            try {
                conn.send(req);
            } catch (Exception e) {
                lock (gate) {
                    if (Conn.hungUp(e)) {
                        // The helper may have said why: that is read first, by
                        // whoever reads.
                        try {
                            waitFor(() => false, HangUpWaitMs);
                        } catch (Exception) {
                            // the connection's end, or nothing came
                        }
                    }
                    sent--;
                    if (failure != null && answersRequest) {
                        throw takeFailure();
                    }
                }
                throw;
            }
            return request;
        }
    }

    /// Waits until `done` or the end of the stream, reading the connection
    /// while nobody else does. Called with `gate` held.
    /// With `limitMs` that long at most.
    private void waitFor(Func<bool> done, int limitMs = Timeout.Infinite) {
        long began = Environment.TickCount64;
        while (!done() && !ended) {
            int left = limitMs;
            if (limitMs != Timeout.Infinite) {
                left = (int) (limitMs - (Environment.TickCount64 - began));
                if (left <= 0) {
                    throw new TimeoutException();
                }
            }
            if (reading) {
                Monitor.Wait(gate, left);
                continue;
            }
            reading = true;
            Monitor.Exit(gate);
            JsonValue frame;
            try {
                frame = limitMs == Timeout.Infinite ? conn.recv() : conn.recvWithin(left);
            } finally {
                Monitor.Enter(gate);
                reading = false;
                Monitor.PulseAll(gate);
            }
            take(frame);
        }
    }

    /// Keeps one frame. Called with `gate` held.
    private void take(JsonValue frame) {
        String type = frame.str("type");
        if (type.Equals("ok")) {
            acked++;
        } else if (type.Equals("error")) {
            ended = true;
            failure = new NanosbError(frame.str("code"), frame.str("message"));
            answersRequest = sent > acked;
        } else if (type.Equals("guest")) {
            String ev = frame.str("event");
            if (ev.Equals("exit") || ev.Equals("error")) {
                ended = true;
            } else {
                pending.Enqueue(frame);
            }
        }
    }

    private NanosbError takeFailure() {
        NanosbError e = failure;
        failure = null;
        return e;
    }

    private static NanosbError endedError() {
        return new NanosbError("transport", "attach stream ended before the ack");
    }

    /// Returns the next guest event, or null at the terminal frame.
    public JsonValue readEvents() {
        lock (gate) {
            waitFor(() => pending.Count > 0);
            if (pending.Count > 0) {
                return pending.Dequeue();
            }
            if (failure != null && !answersRequest) {
                throw takeFailure();
            }
            return null;
        }
    }

    public void close() {
        conn.close();
    }
}