// sandbox.mjs — a handle bound to one sandbox: lifecycle, execution, and
// observability verbs. Filesystem / storage / secrets / snapshots verbs live
// in `sandbox-fs.mjs` (attached to `Sandbox.prototype`) to keep this file
// focused.
import { Conn, NanosbError } from "./conn.mjs";

/** A handle bound to one sandbox. */
export class Sandbox {
  constructor(client, name) {
    this._client = client;
    this._name = name;
  }

  get name() {
    return this._name;
  }

  // ── lifecycle ────────────────────────────────────────────────────────
  async state() {
    return (await this._client._call({ type: "status", name: this._name })).state;
  }

  async info() {
    return this._client.get(this._name);
  }

  /**
   * Start the stopped sandbox. The values of its environment are saved nowhere:
   * what the helper can't find again is named in the `invalid_state` error, and
   * has to be given in `env`.
   */
  async start(env = null) {
    await this._start("start", env);
  }

  async _start(type, env) {
    const req = { type, name: this._name };
    if (env !== null && env !== undefined) {
      if (!this._client.supports("start_env")) {
        throw new NanosbError(
          "unsupported",
          "this helper would start the sandbox without the environment it is given; update the runtime",
        );
      }
      req.env = env;
    }
    await this._client._call(req);
  }

  async stop(force = false) {
    await this._client._call({ type: "stop", name: this._name, force });
  }

  async kill() {
    await this._client._call({ type: "kill", name: this._name });
  }

  async killWith(signal) {
    await this._client._call({ type: "kill", name: this._name, signal });
  }

  /** Restart the sandbox; `env` as for `start`, of a stopped one. */
  async restart(env = null) {
    await this._start("restart", env);
  }

  async wait(timeoutSecs = null) {
    const req = { type: "wait", name: this._name };
    // The wire carries whole seconds; never wait shorter than asked.
    if (timeoutSecs !== null && timeoutSecs !== undefined) req.timeout_secs = Math.ceil(timeoutSecs);
    const resp = await this._client._call(req);
    return {
      exitCode: resp.exit_code,
      exitedAtMs: resp.exited_at_ms,
      state: resp.state,
    };
  }

  async remove(force = false) {
    await this._client._call({ type: "remove", name: this._name, force });
  }

  async pause() {
    await this._client._call({ type: "pause", name: this._name });
  }

  async resume() {
    await this._client._call({ type: "resume", name: this._name });
  }

  async touch() {
    await this._client._call({ type: "touch", name: this._name });
  }

  async drain() {
    await this._client._call({ type: "drain", name: this._name });
  }

  async modify(spec) {
    await this._client._call({ type: "modify", name: this._name, spec });
  }

  async waitUntilStopped(timeoutSecs = 30) {
    const { state } = await this.wait(timeoutSecs);
    return state;
  }

  // ── execution ────────────────────────────────────────────────────────
  async exec(command, args = []) {
    return this.execWith({ command, args });
  }

  async execWith(request) {
    const req = { ...request, type: "exec", name: this._name };
    req.args ??= [];
    return this._client._call(req);
  }

  async shell(script) {
    return this._client._call({ type: "shell", name: this._name, script });
  }

  async execStream(request, onEvent) {
    const req = { ...request, type: "exec_stream", name: this._name };
    req.args ??= [];
    const conn = new Conn(this._client._socket);
    try {
      await conn.open();
      conn.send(req);
      const ack = await conn.recv();
      if (ack.type === "error") {
        throw new NanosbError(ack.code ?? "internal", ack.message ?? "");
      }
      let code = -1;
      while (true) {
        const resp = await conn.nextFrame();
        if (resp.type !== "guest") continue;
        const event = resp.event;
        if (event === "exit") {
          code = resp.code ?? -1;
          onEvent(resp);
          break;
        }
        if (event === "error") {
          onEvent(resp);
          throw new NanosbError("internal", resp.message ?? "");
        }
        onEvent(resp);
      }
      return code;
    } finally {
      conn.close();
    }
  }

  async shellStream(script, onEvent) {
    return this.execStream({ command: script, shell: true }, onEvent);
  }

  async attach(onEvent) {
    const conn = new Conn(this._client._socket);
    try {
      await conn.open();
      conn.send({ type: "attach", name: this._name });
      const ack = await conn.recv();
      if (ack.type === "error") {
        throw new NanosbError(ack.code ?? "internal", ack.message ?? "");
      }
      while (true) {
        const resp = await conn.nextFrame();
        if (resp.type !== "guest") continue;
        onEvent(resp);
        if (resp.event === "exit" || resp.event === "error") break;
      }
    } finally {
      conn.close();
    }
  }

  async attachSession() {
    const conn = new Conn(this._client._socket);
    await conn.open();
    conn.send({ type: "attach", name: this._name });
    const ack = await conn.recv();
    if (ack.type === "error") {
      conn.close();
      throw new NanosbError(ack.code ?? "internal", ack.message ?? "");
    }
    return new AttachSession(conn);
  }

  // ── observability ────────────────────────────────────────────────────
  async metrics() {
    return this._client._call({ type: "metrics", name: this._name });
  }

  async metricsStream(intervalMs, onEvent) {
    const req = { type: "metrics_stream", name: this._name };
    if (intervalMs !== undefined && intervalMs !== null) req.interval_ms = intervalMs;
    const conn = new Conn(this._client._socket);
    try {
      await conn.open();
      conn.send(req);
      const ack = await conn.recv();
      if (ack.type === "error") {
        throw new NanosbError(ack.code ?? "internal", ack.message ?? "");
      }
      while (true) {
        const resp = await conn.nextFrame();
        if (resp.type !== "event") continue;
        if (resp.event === "done") break;
        if (resp.event === "metrics") onEvent(resp);
      }
    } finally {
      conn.close();
    }
  }

  async logs(tail) {
    const req = { type: "logs", name: this._name, follow: false };
    if (tail !== undefined && tail !== null) req.tail = tail;
    return (await this._client._call(req)).lines;
  }

  async logsWith(tail, cursor, source) {
    const req = { type: "logs", name: this._name, follow: false };
    if (tail !== undefined && tail !== null) req.tail = tail;
    if (cursor !== undefined && cursor !== null) req.cursor = cursor;
    if (source !== undefined && source !== null) req.source = source;
    return (await this._client._call(req)).lines;
  }

  async logsFollow(onLine, tail) {
    return this.logsFollowWith(onLine, tail, undefined, undefined);
  }

  async logsFollowWith(onLine, tail, cursor, source) {
    const req = { type: "logs", name: this._name, follow: true };
    if (tail !== undefined && tail !== null) req.tail = tail;
    if (cursor !== undefined && cursor !== null) req.cursor = cursor;
    if (source !== undefined && source !== null) req.source = source;
    const conn = new Conn(this._client._socket);
    try {
      await conn.open();
      conn.send(req);
      const ack = await conn.recv();
      if (ack.type === "error") {
        throw new NanosbError(ack.code ?? "internal", ack.message ?? "");
      }
      while (true) {
        const resp = await conn.nextFrame();
        if (resp.type !== "event") continue;
        if (resp.event === "done") break;
        if (resp.event === "log") onLine(resp);
      }
    } finally {
      conn.close();
    }
  }
}

/** The most of a text in one `attach_input` frame, 64 KiB at most: the helper
 * refuses a frame that is too long. */
const INPUT_CHUNK = 16 * 1024;

/** A live attach session: drive console input/resize and read guest events
 * on the same connection. `readEvents` returns `null` once the stream ends.
 * A pending `readEvents` and a `sendInput` or `resize` may overlap. */
export class AttachSession {
  constructor(conn) {
    this._conn = conn;
    this._pending = []; // guest events not yet given out by readEvents
    this._ended = false;
    this._sent = 0; // control requests sent
    this._acked = 0; // control requests acked (acks come in request order)
    this._reading = null; // the read under way, shared by everyone who waits
  }

  async sendInput(data) {
    const text = Buffer.from(data).toString("utf8");
    const frames = [];
    for (let at = 0; at < text.length || at === 0; ) {
      let end = at + INPUT_CHUNK;
      // Not between the halves of a character.
      if (end < text.length && (text.charCodeAt(end) & 0xfc00) === 0xdc00) end -= 1;
      frames.push({ type: "attach_input", data: text.slice(at, end) });
      at = end;
    }
    await this._control(...frames);
  }

  async resize(cols, rows) {
    await this._control({ type: "attach_resize", cols, rows });
  }

  /** Send control requests in a row and wait for their acks. The helper sends console
   * output whenever there is some, so also before the ack: it is kept for
   * `readEvents`. */
  async _control(...messages) {
    if (!this._ended) {
      for (const message of messages) {
        this._conn.send(message);
        this._sent += 1;
      }
      const request = this._sent;
      while (this._acked < request && !this._ended) await this._readFrame();
      if (this._acked >= request) return;
    }
    throw new NanosbError("transport", "attach stream ended before the ack");
  }

  async readEvents() {
    while (!this._pending.length && !this._ended) await this._readFrame();
    return this._pending.shift() ?? null;
  }

  /** Read one frame and put it where it belongs. A `readEvents` and a
   * `sendInput` that wait at the same time wait for the same frame. */
  _readFrame() {
    this._reading ??= this._conn
      .recv()
      .then((resp) => {
        if (resp.type === "ok") this._acked += 1;
        else if (resp.type === "error") {
          this._ended = true; // nothing follows an error
          throw new NanosbError(resp.code ?? "internal", resp.message ?? "");
        } else if (resp.type === "guest") {
          if (resp.event === "exit" || resp.event === "error") this._ended = true;
          else this._pending.push(resp);
        }
      })
      .finally(() => {
        this._reading = null;
      });
    return this._reading;
  }

  close() {
    this._conn.close();
  }
}