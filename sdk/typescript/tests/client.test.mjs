// client.test.mjs — unit tests for the TypeScript SDK using an in-process
// fake NDJSON helper on a temp endpoint: a Unix socket, or on Windows a named
// pipe plus its endpoint file (mirrors sdk/python/tests/test_client.py).
import { test, after } from "node:test";
import assert from "node:assert/strict";
import { EventEmitter } from "node:events";
import { Duplex } from "node:stream";
import { Worker } from "node:worker_threads";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

const _tmpDirs = [];
after(() => {
  for (const d of _tmpDirs) rmSync(d, { recursive: true, force: true });
});
import { createServer } from "node:net";
import {
  SandboxClient,
  NanosbError,
  SandboxBuilder,
  VolumeBuilder,
  PROTOCOL_VERSION,
  PROTOCOL_MIN,
  PROTOCOL_MAX,
} from "../nanosandbox/index.mjs";
import { makeLineReader, readBeforeFailing } from "../nanosandbox/conn.mjs";
import { windowsPipeName } from "../nanosandbox/winpipe.mjs";
import { IS_WINDOWS, listenEndpoint } from "./endpoint.mjs";

/** A scripted NDJSON helper on a temp endpoint (Unix socket / named pipe). */
class FakeHelper {
  constructor(opts = {}) {
    this._dir = mkdtempSync(join(tmpdir(), "nanosb-ts-"));
    _tmpDirs.push(this._dir);
    this.path = join(this._dir, "helper.sock");
    // `protocol: undefined` sends a hello_ok without a version.
    this.protocol = "protocol" in opts ? opts.protocol : PROTOCOL_VERSION;
    this.capabilities = opts.capabilities ?? ["lifecycle", "exec", "fs", "logs", "metrics"];
    this._queue = [];
    this._requests = [];
    this._server = createServer((conn) => this._handle(conn));
    this._endpoint = null;
  }

  async start() {
    this._endpoint = await listenEndpoint(this._server, this.path);
  }

  push(obj) {
    this._queue.push(JSON.stringify(obj));
  }

  _pop() {
    return this._queue.length ? this._queue.shift() : null;
  }

  requests() {
    return this._requests;
  }

  static _isStreaming(req) {
    const type = req.type;
    if (type === "exec_stream" || type === "attach" || type === "metrics_stream") return true;
    if (type === "logs" && req.follow) return true;
    return false;
  }

  static _isTerminal(line) {
    let obj;
    try {
      obj = JSON.parse(line);
    } catch {
      return false;
    }
    if (obj.type === "guest") return obj.event === "exit" || obj.event === "error";
    if (obj.type === "event") return obj.event === "done";
    return false;
  }

  async _handle(conn) {
    const readLine = makeLineReader(conn);
    try {
      while (true) {
        const line = await readLine();
        if (line === null) break;
        const req = JSON.parse(line);
        this._requests.push(req);
        if (req.type === "hello") {
          conn.write(
            JSON.stringify({
              type: "hello_ok",
              protocol: this.protocol,
              helper_version: "test",
              capabilities: this.capabilities ?? ["lifecycle", "exec", "fs", "logs", "metrics"],
            }) + "\n",
          );
          continue;
        }
        const streaming = FakeHelper._isStreaming(req);
        let scripted = this._pop();
        if (scripted === null) {
          scripted = JSON.stringify({ type: "error", code: "internal", message: "no script" });
        }
        conn.write(scripted + "\n");
        if (streaming && !FakeHelper._isTerminal(scripted)) {
          // Flush the rest of the scripted stream without waiting for another
          // request line (the client only sends one for streams).
          while (true) {
            const next = this._pop();
            if (next === null) break;
            conn.write(next + "\n");
            if (FakeHelper._isTerminal(next)) break;
          }
        }
      }
    } catch {
      // connection closed
    }
    conn.destroySoon();
  }

  close() {
    this._endpoint?.close();
  }
}

async function withHelper(fn, opts) {
  const helper = new FakeHelper(opts);
  await helper.start();
  try {
    await fn(helper);
  } finally {
    helper.close();
  }
}

test("handshake and capabilities", async () => {
  await withHelper(async (helper) => {
    const client = await SandboxClient.connect(helper.path);
    assert.ok(client.capabilities().includes("lifecycle"));
    assert.ok(client.supports("exec"));
  });
});

test("hello offers 1.0.0..1.1.0 and exposes the negotiated version", async () => {
  for (const protocol of ["1.0.0", "1.1.0"]) {
    await withHelper(
      async (helper) => {
        const client = await SandboxClient.connect(helper.path);
        assert.equal(client.protocolVersion(), protocol);
        assert.equal(client.helperVersion(), "test");
        const hello = helper.requests().find((r) => r.type === "hello");
        assert.equal(hello.protocol_min, "1.0.0");
        assert.equal(hello.protocol_max, "1.1.0");
        assert.equal(hello.client, "nanosandbox-typescript");
        assert.equal(typeof hello.sdk_version, "string");
      },
      { protocol },
    );
  }
  assert.equal(PROTOCOL_MIN, "1.0.0");
  assert.equal(PROTOCOL_MAX, "1.1.0");
});

test("hello asks for unknown capabilities and tolerates them", async () => {
  await withHelper(
    async (helper) => {
      const client = await SandboxClient.connect(helper.path);
      assert.equal(helper.requests()[0].accept_unknown_capabilities, true);
      assert.ok(client.supports("shared_volumes"));
      assert.ok(client.supports("from_the_future"));
    },
    { capabilities: ["lifecycle", "shared_volumes", "from_the_future"] },
  );
});

test("hello rejects a protocol outside 1.0.0..1.1.0", async () => {
  for (const protocol of ["0.9.0", "1.2.0", "2.0.0", undefined]) {
    await withHelper(
      async (helper) => {
        await assert.rejects(SandboxClient.connect(helper.path), (e) => {
          assert.ok(e instanceof NanosbError);
          assert.equal(e.code, "incompatible_version");
          return true;
        });
      },
      { protocol },
    );
  }
});

test("a missing endpoint fails with ENOENT", async () => {
  const dir = mkdtempSync(join(tmpdir(), "nanosb-ts-"));
  _tmpDirs.push(dir);
  await assert.rejects(SandboxClient.connect(join(dir, "helper.sock")), (e) => {
    assert.equal(e.code, "ENOENT");
    return true;
  });
});

test("ping", async () => {
  await withHelper(async (helper) => {
    helper.push({ type: "pong", version: "9" });
    const client = await SandboxClient.connect(helper.path);
    assert.equal(await client.ping(), "9");
  });
});

test("list", async () => {
  await withHelper(async (helper) => {
    helper.push({ type: "list", sandboxes: [{ name: "a", state: "running", image: "alpine" }] });
    const client = await SandboxClient.connect(helper.path);
    assert.equal((await client.list())[0].name, "a");
  });
});

test("exec", async () => {
  await withHelper(async (helper) => {
    helper.push({
      type: "exec_result",
      exit_code: 0,
      stdout: "hi\n",
      stderr: "",
      duration_ms: 1,
    });
    const client = await SandboxClient.connect(helper.path);
    const out = await client.sandbox("a").exec("echo", ["hi"]);
    assert.equal(out.stdout, "hi\n");
  });
});

test("error is typed", async () => {
  await withHelper(async (helper) => {
    helper.push({ type: "error", code: "not_found", message: "nope" });
    const client = await SandboxClient.connect(helper.path);
    try {
      await client.get("missing");
      assert.fail("expected NanosbError");
    } catch (e) {
      assert.ok(e instanceof NanosbError);
      assert.ok(e.isNotFound());
    }
  });
});

test("fs write then read", async () => {
  await withHelper(async (helper) => {
    helper.push({ type: "ok", version: "1" });
    helper.push({ type: "fs_data", data_base64: "aGVsbG8=", eof: true });
    const client = await SandboxClient.connect(helper.path);
    const box = client.sandbox("a");
    await box.fsWrite("/tmp/x", Buffer.from("hello"));
    assert.equal((await box.fsRead("/tmp/x")).toString(), "hello");
  });
});

test("exec stream", async () => {
  await withHelper(async (helper) => {
    helper.push({ type: "ok", version: "1" });
    helper.push({ type: "guest", event: "stdout", data: "a" });
    helper.push({ type: "guest", event: "exit", code: 0 });
    const client = await SandboxClient.connect(helper.path);
    const events = [];
    const code = await client.sandbox("a").execStream({ command: "x" }, (ev) => events.push(ev));
    assert.equal(code, 0);
    assert.equal(events[0].data, "a");
  });
});

test("builder", () => {
  const spec = new SandboxBuilder("alpine")
    .withName("demo")
    .withResources(2, 512)
    .publishTcp(8080, 80)
    .withLabel("team", "sdk")
    .build();
  assert.equal(spec.name, "demo");
  assert.equal(spec.network.publish[0].protocol, "tcp");
  assert.equal(spec.labels.team, "sdk");
});

test("builder mount and secret methods", () => {
  const spec = new SandboxBuilder("alpine")
    .detached(false)
    .hostname("box")
    .mountFile("/host/f", "/guest/f")
    .mountTmpfs("/tmp")
    .mountOptions(["noexec", "nosuid"])
    .mountOwner(1000, 1000)
    .secretEnv("API_KEY", "api-key")
    .build();
  assert.equal(spec.detached, false);
  assert.equal(spec.hostname, "box");
  assert.equal(spec.mounts[0].file, true);
  assert.equal(spec.mounts[1].tmpfs, true);
  assert.equal(spec.mounts[1].mount_type, "tmpfs");
  assert.deepEqual(spec.mounts[1].options, ["noexec", "nosuid"]);
  assert.equal(spec.mounts[1].uid, 1000);
  assert.equal(spec.mounts[1].gid, 1000);
  assert.equal(spec.secret_env.API_KEY, "api-key");
});

test("sandbox builder: fields set directly", () => {
  const builder = new SandboxBuilder("alpine");
  builder.hostname = "box";
  builder.detached = false;
  builder.secretEnv = { A: "a" };
  const spec = builder.build();
  assert.equal(spec.hostname, "box");
  assert.equal(spec.detached, false);
  assert.deepEqual(spec.secret_env, { A: "a" });
});

test("volume builder", () => {
  const vol = new VolumeBuilder("data").withDir("/tmp/data").volumeQuota(1024).build();
  assert.equal(vol.name, "data");
  assert.equal(vol.dir, "/tmp/data");
  assert.equal(vol.quota_bytes, 1024);
  assert.deepEqual(new VolumeBuilder("data").build(), { name: "data" });
  assert.deepEqual(new VolumeBuilder("data").diskImage("/a.raw").fstype("ext4").build(), {
    name: "data",
    disk_image: "/a.raw",
    fstype: "ext4",
  });
  const byField = new VolumeBuilder("data").diskImage("/a.raw");
  byField.diskImage = "/b.raw";
  byField.fstype = "ext4";
  assert.deepEqual(byField.build(), { name: "data", disk_image: "/b.raw", fstype: "ext4" });
});

test("shared volume builders", () => {
  assert.deepEqual(VolumeBuilder.shared("home", 1073741824).build(), {
    name: "home",
    quota_bytes: 1073741824,
    managed: true,
  });
  const spec = new SandboxBuilder("alpine")
    .mountVolume("home", "/home/developer")
    .mountVolume("data", "/data", true)
    .build();
  assert.deepEqual(spec.mounts, [
    { volume: "home", guest_path: "/home/developer", readonly: false },
    { volume: "data", guest_path: "/data", readonly: true },
  ]);
});

test("modify", async () => {
  await withHelper(async (helper) => {
    helper.push({ type: "ok", version: "1" });
    const client = await SandboxClient.connect(helper.path);
    await client.sandbox("a").modify({ idle_timeout_secs: 300, labels: { team: "sdk" } });
  });
});

test("wait until stopped", async () => {
  await withHelper(async (helper) => {
    helper.push({ type: "wait", exit_code: 0, exited_at_ms: 1234, state: "stopped" });
    const client = await SandboxClient.connect(helper.path);
    const state = await client.sandbox("a").waitUntilStopped(5);
    assert.equal(state, "stopped");
  });
});

test("wait returns exit triple", async () => {
  await withHelper(async (helper) => {
    helper.push({ type: "wait", exit_code: 137, exited_at_ms: 1234, state: "stopped" });
    const client = await SandboxClient.connect(helper.path);
    const res = await client.sandbox("a").wait(30);
    assert.equal(res.exitCode, 137);
    assert.equal(res.exitedAtMs, 1234);
    assert.equal(res.state, "stopped");
  });
});

test("wait omits timeout_secs when null", async () => {
  await withHelper(async (helper) => {
    helper.push({ type: "wait", exit_code: 0, exited_at_ms: 0, state: "stopped" });
    const client = await SandboxClient.connect(helper.path);
    await client.sandbox("a").wait();
    const req = helper.requests().find((r) => r.type === "wait");
    assert.equal(req.name, "a");
    assert.equal(req.timeout_secs, undefined);
  });
});

test("killWith sends signal 15", async () => {
  await withHelper(async (helper) => {
    helper.push({ type: "ok", version: "1" });
    const client = await SandboxClient.connect(helper.path);
    await client.sandbox("a").killWith(15);
    const req = helper.requests().find((r) => r.type === "kill");
    assert.equal(req.signal, 15);
  });
});

test("start sends the environment to a helper that takes it", async () => {
  await withHelper(async (helper) => {
    let client = await SandboxClient.connect(helper.path);
    await assert.rejects(client.sandbox("a").start({ K: "v" }), { code: "unsupported" });
    helper.capabilities = ["lifecycle", "start_env"];
    client = await SandboxClient.connect(helper.path);
    for (const verb of ["start", "restart"]) {
      helper.push({ type: "ok", version: "1" });
      await client.sandbox("a")[verb]({ K: "v" });
      assert.deepEqual(helper.requests().find((r) => r.type === verb).env, { K: "v" });
    }
  });
});

test("restart sends restart frame", async () => {
  await withHelper(async (helper) => {
    helper.push({ type: "ok", version: "1" });
    const client = await SandboxClient.connect(helper.path);
    await client.sandbox("a").restart();
    assert.ok(helper.requests().some((r) => r.type === "restart"));
  });
});

test("wait error frame rejects", async () => {
  await withHelper(async (helper) => {
    helper.push({ type: "error", code: "internal", message: "boom" });
    const client = await SandboxClient.connect(helper.path);
    try {
      await client.sandbox("a").wait(5);
      assert.fail("expected NanosbError");
    } catch (e) {
      assert.ok(e instanceof NanosbError);
      assert.equal(e.message, "boom");
    }
  });
});

test("shell stream", async () => {
  await withHelper(async (helper) => {
    helper.push({ type: "ok", version: "1" });
    helper.push({ type: "guest", event: "stdout", data: "hi" });
    helper.push({ type: "guest", event: "exit", code: 0 });
    const client = await SandboxClient.connect(helper.path);
    const out = [];
    const code = await client.sandbox("a").shellStream("echo hi", (ev) => out.push(ev));
    assert.equal(code, 0);
    assert.equal(out[0].data, "hi");
  });
});

test("attach session drives input resize and reads events", async () => {
  await withHelper(async (helper) => {
    helper.push({ type: "ok", version: "1" }); // attach ack
    helper.push({ type: "ok", version: "1" }); // send_input ack
    helper.push({ type: "ok", version: "1" }); // resize ack
    helper.push({ type: "guest", event: "stdout", data: "hi" });
    helper.push({ type: "guest", event: "exit", code: 0 });
    const client = await SandboxClient.connect(helper.path);
    const session = await client.sandbox("a").attachSession();
    try {
      await session.sendInput(Buffer.from("x"));
      await session.resize(80, 24);
      const out = [];
      while (true) {
        const ev = await session.readEvents();
        if (ev === null) break;
        out.push(ev.data);
      }
      assert.deepEqual(out, ["hi"]);
    } finally {
      session.close();
    }
  });
});

const OK = { type: "ok", version: "1" };
const stdout = (data) => ({ type: "guest", event: "stdout", data });
const EXIT = { type: "guest", event: "exit", code: 0 };

/** Run `fn` with an attach session whose helper sends `frames` after the ack. */
async function withAttach(frames, fn) {
  await withHelper(async (helper) => {
    for (const frame of [OK, ...frames]) helper.push(frame);
    const client = await SandboxClient.connect(helper.path);
    const session = await client.sandbox("a").attachSession();
    try {
      await fn(session);
    } finally {
      session.close();
    }
  });
}

test("attach keeps output that comes before an ack", async () => {
  const frames = [stdout("one"), stdout("two"), OK, stdout("three"), OK, stdout("four"), EXIT];
  await withAttach(frames, async (session) => {
    await session.sendInput(Buffer.from("x"));
    await session.resize(80, 24);
    const out = [];
    for (let i = 0; i < 4; i++) out.push((await session.readEvents())?.data);
    assert.deepEqual(out, ["one", "two", "three", "four"]);
    assert.equal(await session.readEvents(), null);
    assert.equal(await session.readEvents(), null); // still the end
  });
});

test("attach keeps an end that comes before an ack", async () => {
  await withAttach([stdout("last"), EXIT], async (session) => {
    await assert.rejects(session.sendInput(Buffer.from("x")), { code: "transport" });
    assert.equal((await session.readEvents())?.data, "last");
    assert.equal(await session.readEvents(), null);
    assert.equal(await session.readEvents(), null);
    await assert.rejects(session.resize(80, 24), NanosbError);
  });
});

test("attach raises an error that answers input", { timeout: 5000 }, async () => {
  await withAttach([stdout("kept"), { type: "error", code: "io", message: "no pty" }], async (session) => {
    await assert.rejects(session.resize(80, 24), { code: "io" });
    assert.equal((await session.readEvents())?.data, "kept");
    // Nothing more comes, and the connection stays open.
    assert.equal(await session.readEvents(), null);
    assert.equal(await session.readEvents(), null);
  });
});

test("attach ends with an error met while reading", { timeout: 5000 }, async () => {
  await withAttach([stdout("kept"), { type: "error", code: "io", message: "gone" }], async (session) => {
    assert.equal((await session.readEvents())?.data, "kept");
    await assert.rejects(session.readEvents(), { code: "io" });
    assert.equal(await session.readEvents(), null);
    assert.equal(await session.readEvents(), null);
  });
});

/** A helper on a thread of its own, which goes on while this one is busy. After the
 * attach it does as `then` says: "hang up" with a reason 50 ms later, or "stay".
 * `heard` resolves with what it was sent until the connection ended. */
async function threadHelper(then) {
  const dir = mkdtempSync(join(tmpdir(), "nanosb-ts-"));
  _tmpDirs.push(dir);
  const path = join(dir, "helper.sock");
  const worker = new Worker(
    `const { workerData: { listen, then }, parentPort } = require("node:worker_threads");
    const say = (c, o) => c.write(JSON.stringify(o) + "\\n");
    require("node:net").createServer((c) => {
      let text = "", attached = false, seen = 0;
      c.on("error", () => {});
      c.on("close", () => attached && parentPort.postMessage(text));
      c.on("data", (d) => {
        text += d;
        for (const line of text.slice(seen).split("\\n").slice(0, -1)) {
          seen += line.length + 1;
          const { type } = JSON.parse(line);
          if (type === "hello") say(c, { type: "hello_ok", protocol: "1.1.0", capabilities: ["exec"] });
          else say(c, { type: "ok", version: "1" });
          if (type !== "attach") continue;
          attached = true;
          if (then === "hang up") setTimeout(() => {
            say(c, { type: "error", code: "io", message: "gone" });
            c.destroySoon();
          }, 50);
        }
      });
    }).listen(listen, () => parentPort.postMessage("up"));`,
    { eval: true, workerData: { then, listen: IS_WINDOWS ? windowsPipeName(path) : path } },
  );
  const message = () => new Promise((resolve) => worker.once("message", resolve));
  await message();
  if (IS_WINDOWS) writeFileSync(path, "");
  const heard = message();
  const session = await (await SandboxClient.connect(path)).sandbox("a").attachSession();
  return { session, heard, stop: () => worker.terminate() };
}

test("why the helper hung up is told, also when it did while we were busy", { timeout: 20000 }, async () => {
  for (let i = 0; i < 5; i++) {
    const { session, stop } = await threadHelper("hang up");
    const until = Date.now() + 200;
    while (Date.now() < until); // nothing is read meanwhile
    await assert.rejects(session.sendInput(Buffer.from("x")), { code: "io" });
    assert.equal(await session.readEvents(), null);
    session.close();
    await stop();
  }
});

test("an input followed by a close at once arrives", { timeout: 20000 }, async () => {
  const { session, heard, stop } = await threadHelper("stay");
  const sent = session.sendInput(Buffer.from("last words")).catch((err) => err.code);
  session.close();
  assert.match(await heard, /last words/);
  assert.ok([undefined, "transport"].includes(await sent), "it ends, acked or not");
  await stop();
});

test("a write's error waits for the reading side, but not for ever", { timeout: 20000 }, async () => {
  const failing = (code) => {
    const sock = new Duplex({
      read() {},
      write: (_chunk, _encoding, done) => done(Object.assign(new Error(code), { code })),
    });
    readBeforeFailing(sock, 100);
    const readLine = makeLineReader(sock);
    sock.write("x");
    return { sock, readLine, began: Date.now() };
  };
  const { sock, readLine } = failing("EPIPE");
  sock.push("why\n");
  sock.push(null);
  assert.equal(await readLine(), "why");
  const silent = failing("EPIPE");
  await assert.rejects(async () => {
    if ((await silent.readLine()) === null) throw new Error("ended");
  });
  assert.ok(Date.now() - silent.began < 5000);
  assert.ok(silent.sock.destroyed);
  // Any other error says nothing of the helper: at once.
  const other = failing("ENOSPC");
  await new Promise((resolve) => other.sock.once("close", resolve));
  assert.ok(Date.now() - other.began < 90);
});

/** The helper says why it hangs up; the send that fails then is no reason to
 * forget it. */
test("what came before a connection error is still read", async () => {
  const sock = new EventEmitter();
  const readLine = makeLineReader(sock);
  sock.emit("data", Buffer.from('{"type":"error","code":"io"}\n'));
  sock.emit("error", new Error("write EPIPE"));
  assert.equal(await readLine(), '{"type":"error","code":"io"}');
  await assert.rejects(readLine(), /EPIPE/);
});

test("attach input while a read waits: both get their own frames, in order", async () => {
  const frames = [stdout("one"), OK, stdout("two"), OK, stdout("three"), EXIT];
  await withAttach(frames, async (session) => {
    const out = [];
    const reads = (async () => {
      for (let ev = await session.readEvents(); ev !== null; ev = await session.readEvents()) {
        out.push(ev.data);
      }
    })();
    await Promise.all([session.sendInput(Buffer.from("x")), session.resize(80, 24), reads]);
    assert.deepEqual(out, ["one", "two", "three"]);
  });
});

test("attach sends a large input in frames", { timeout: 20000 }, async () => {
  const text = Array.from({ length: 40000 }, (_, i) => `${i}\u{1f980}`).join("");
  await withHelper(async (helper) => {
    for (let i = 0; i < 40; i++) helper.push(OK);
    const client = await SandboxClient.connect(helper.path);
    const session = await client.sandbox("a").attachSession();
    // Another input at the same time does not come between its frames.
    await Promise.all([session.sendInput(Buffer.from(text)), session.sendInput(Buffer.from("other"))]);
    await session.sendInput(Buffer.alloc(0));
    // (The scripted acks come at once: the helper may still be reading.)
    const inputs = () => helper.requests().filter((r) => r.type === "attach_input").map((r) => r.data);
    while (inputs().at(-1) !== "") await new Promise((done) => setTimeout(done, 5));
    session.close();
    const sent = inputs();
    assert.deepEqual(sent.splice(-2), ["other", ""]);
    assert.ok(sent.length > 3, `${sent.length} frames`);
    assert.ok(sent.every((data) => Buffer.byteLength(data) <= 64 * 1024));
    assert.ok(sent.join("") === text, "the input is damaged");
  });
});

test("long non-ASCII text is kept", async () => {
  await withHelper(async (helper) => {
    // Whatever a read's size, one half has a character across its end.
    const text = "\u00e9".repeat(60_000) + "a" + "\u00e9".repeat(60_000);
    helper.push({ type: "fs_content", content: text });
    const client = await SandboxClient.connect(helper.path);
    assert.equal((await client.sandbox("a").fsReadToString("/tmp/a")) === text, true);
  });
});

// The helper reads `timeout_secs` as an unsigned integer and refuses 1.5.
test("wait sends whole seconds, rounded up", async () => {
  await withHelper(async (helper) => {
    const client = await SandboxClient.connect(helper.path);
    const box = client.sandbox("a");
    for (const [secs, want] of [[undefined, 30], [5, 5], [1.5, 2], [0.2, 1]]) {
      helper.push({ type: "wait", exit_code: 0, exited_at_ms: 1, state: "stopped" });
      await box.waitUntilStopped(secs);
      assert.equal(helper.requests().at(-1).timeout_secs, want);
    }
  });
});

test("metrics stream", async () => {
  await withHelper(async (helper) => {
    helper.push({ type: "ok", version: "1" });
    helper.push({
      type: "event",
      event: "metrics",
      cpu_percent: 1.5,
      memory_used_bytes: 10,
      memory_total_bytes: 100,
      disk_used_bytes: 0,
      disk_total_bytes: 0,
      net_rx_bytes: 0,
      net_tx_bytes: 0,
      timestamp_ms: 0,
    });
    helper.push({ type: "event", event: "done" });
    const client = await SandboxClient.connect(helper.path);
    const samples = [];
    await client.sandbox("a").metricsStream(100, (ev) => samples.push(ev));
    assert.equal(samples.length, 1);
    assert.equal(samples[0].cpu_percent, 1.5);
  });
});

test("logs with cursor and source", async () => {
  await withHelper(async (helper) => {
    helper.push({
      type: "logs",
      lines: [{ cursor: 5, timestamp_ms: 0, source: "stdout", data: "x" }],
      next_cursor: 6,
    });
    const client = await SandboxClient.connect(helper.path);
    const lines = await client.sandbox("a").logsWith(10, 5, "stdout");
    assert.equal(lines.length, 1);
    assert.equal(lines[0].cursor, 5);
  });
});

test("logs follow with cursor and source", async () => {
  await withHelper(async (helper) => {
    helper.push({ type: "ok", version: "1" });
    helper.push({
      type: "event",
      event: "log",
      cursor: 5,
      timestamp_ms: 0,
      source: "stdout",
      data: "x",
    });
    helper.push({ type: "event", event: "done" });
    const client = await SandboxClient.connect(helper.path);
    const out = [];
    await client.sandbox("a").logsFollowWith((ev) => out.push(ev), 10, 5, "stdout");
    assert.deepEqual(out.map((line) => line.data), ["x"]);
  });
});

test("fs read range", async () => {
  await withHelper(async (helper) => {
    helper.push({ type: "fs_data", data_base64: "aGVsbG8=", eof: true });
    const client = await SandboxClient.connect(helper.path);
    assert.equal((await client.sandbox("a").fsReadRange("/tmp/x", 0, 5)).toString(), "hello");
  });
});

test("fs read stream chunks", async () => {
  await withHelper(async (helper) => {
    helper.push({ type: "fs_data", data_base64: "aGVsbG8=", eof: true });
    helper.push({ type: "fs_data", data_base64: "", eof: true });
    const client = await SandboxClient.connect(helper.path);
    const out = [];
    await client.sandbox("a").fsReadStream("/tmp/x", 3, (chunk) => out.push(chunk));
    assert.equal(Buffer.concat(out).toString(), "hello");
  });
});

test("fs write stream", async () => {
  await withHelper(async (helper) => {
    helper.push({ type: "ok", version: "1" }); // opening ack
    helper.push({ type: "ok", version: "1" }); // chunk 1 ack
    helper.push({ type: "ok", version: "1" }); // chunk 2 ack
    const client = await SandboxClient.connect(helper.path);
    await client.sandbox("a").fsWriteStream("/tmp/big.bin", Buffer.from("chunk1chunk2"), 6);
  });
});

test("volume get remove and fs", async () => {
  await withHelper(async (helper) => {
    helper.push({ type: "volume", name: "data", dir: "/tmp/vol-data", used_bytes: 0 });
    helper.push({ type: "volume", name: "data", dir: "/tmp/vol-data", used_bytes: 0 });
    helper.push({ type: "ok", version: "1" });
    const client = await SandboxClient.connect(helper.path);
    const box = client.sandbox("a");
    assert.equal((await box.volumeGet("data")).name, "data");
    assert.equal(await box.volumeFs("data"), "/tmp/vol-data");
    await box.volumeRemove("data");
  });
});

test("volume calls on the client send no sandbox name", async () => {
  const home = { type: "volume", name: "home", used_bytes: 0, managed: true };
  const copy = { ...home, name: "home 2" };
  const v1 = { id: "v1", volume: "home", created_at_ms: 1000, reason: "manual", disk_bytes: 1 };
  const v2 = { ...v1, id: "v2", created_at_ms: 2000, reason: "stop" };
  const saved = { type: "volume_checkpoint", ...v1 };
  const spec = { name: "home", quota_bytes: 1073741824, managed: true };
  // call, request sent, helper's answer, result
  const cases = [
    [(c) => c.volumeCreate(spec), { type: "volume_create", volume: spec }, home, home],
    [(c) => c.volumeList(), { type: "volume_list" }, { type: "volumes", volumes: [home] }, [home]],
    [(c) => c.volumeGet("home"), { type: "volume_get", volume: "home" }, home, home],
    [
      (c) => c.volumeRemove("home"),
      { type: "volume_remove", volume: "home" },
      { type: "ok", version: "1" },
      undefined,
    ],
    [
      (c) => c.volumeCheckpoint("home"),
      { type: "volume_checkpoint", volume: "home" },
      saved,
      saved,
    ],
    [
      (c) => c.volumeCheckpoints("home"),
      { type: "volume_checkpoints", volume: "home" },
      { type: "volume_checkpoints", checkpoints: [v2, v1] },
      [v2, v1],
    ],
    [
      (c) => c.volumeRestore("home", "v1"),
      { type: "volume_restore", volume: "home", checkpoint: "v1" },
      home,
      home,
    ],
    [
      (c) => c.volumeCopy("home", "home 2"),
      { type: "volume_copy", volume: "home", new_name: "home 2" },
      copy,
      copy,
    ],
  ];
  await withHelper(async (helper) => {
    const client = await SandboxClient.connect(helper.path);
    for (const [call, request, answer, result] of cases) {
      helper.push(answer);
      assert.deepEqual(await call(client), result);
      assert.deepEqual(helper.requests().at(-1), request);
    }
  });
});

test("volume errors keep their code", async () => {
  await withHelper(async (helper) => {
    const client = await SandboxClient.connect(helper.path);
    helper.push({ type: "error", code: "invalid_state", message: "volume 'home' is in use" });
    await assert.rejects(client.volumeRestore("home", "v1"), (e) => {
      assert.ok(e instanceof NanosbError);
      assert.equal(e.code, "invalid_state");
      assert.equal(e.message, "volume 'home' is in use");
      return true;
    });
    helper.push({ type: "error", code: "not_found", message: "no volume 'x'" });
    await assert.rejects(client.volumeCheckpoints("x"), (e) => e.isNotFound());
  });
});

test("mount add", async () => {
  await withHelper(async (helper) => {
    helper.push({ type: "ok", version: "1" });
    const client = await SandboxClient.connect(helper.path);
    await client.sandbox("a").mountAdd({
      host_path: "data",
      guest_path: "/mnt/data",
      mount_type: "bind",
    });
  });
});

test("secret remove", async () => {
  await withHelper(async (helper) => {
    helper.push({ type: "ok", version: "1" });
    const client = await SandboxClient.connect(helper.path);
    await client.sandbox("a").secretRemove("API_KEY");
  });
});

test("snapshot restore fork remove", async () => {
  await withHelper(async (helper) => {
    helper.push({ type: "ok", version: "1" });
    helper.push({ type: "ok", version: "1" });
    helper.push({ type: "ok", version: "1" });
    const client = await SandboxClient.connect(helper.path);
    const box = client.sandbox("a");
    await box.snapshotRestore("snap-1", "box");
    await box.snapshotFork("snap-1", "forked");
    await box.snapshotRemove("snap-1");
  });
});

test("list page returns next cursor", async () => {
  await withHelper(async (helper) => {
    helper.push({
      type: "list",
      sandboxes: [{ name: "a", state: "running", image: "alpine" }],
      next_cursor: "abc",
    });
    const client = await SandboxClient.connect(helper.path);
    const page = await client.listPage(10, "prev", "team=sdk");
    assert.equal(page.sandboxes.length, 1);
    assert.equal(page.next_cursor, "abc");
  });
});

test("list with label", async () => {
  await withHelper(async (helper) => {
    helper.push({
      type: "list",
      sandboxes: [{ name: "a", state: "running", image: "alpine" }],
    });
    const client = await SandboxClient.connect(helper.path);
    assert.equal((await client.listWithLabel("team=sdk"))[0].name, "a");
  });
});

test("snapshots", async () => {
  await withHelper(async (helper) => {
    helper.push({
      type: "snapshots",
      snapshots: [{ id: "snap-1", sandbox: "box", created_at_ms: 1000 }],
    });
    const client = await SandboxClient.connect(helper.path);
    assert.equal((await client.snapshots())[0].id, "snap-1");
  });
});