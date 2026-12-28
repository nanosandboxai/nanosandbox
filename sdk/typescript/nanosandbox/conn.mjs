// conn.mjs — connection, handshake, and NDJSON framing for the nanosandbox helper.
//
// The helper speaks NDJSON over a Unix stream socket (on Windows a named pipe,
// docs/protocol/protocol.md section 2.1, see winpipe.mjs). Every connection begins
// with a `hello` handshake; each request yields one response frame, and
// streaming verbs then emit additional `guest`/`event` frames terminated by an
// exit/done frame. This module owns the wire: dialing, line framing, and the
// typed error surface. It is stdlib-only (`node:net`).
import { connect } from "node:net";

import { sdkVersion } from "./version.mjs";
import { dialWindows } from "./winpipe.mjs";

/** Oldest protocol version this client speaks (offered as `protocol_min`). */
export const PROTOCOL_MIN = "1.0.0";
/**
 * Newest protocol version this client speaks (offered as `protocol_max`).
 * `1.1.0` only lets `hello_ok` carry the `docker`/`docker_bridge` capabilities.
 */
export const PROTOCOL_MAX = "1.1.0";
/** Every version a `hello_ok` may answer. */
export const SUPPORTED_PROTOCOLS = Object.freeze(["1.0.0", "1.1.0"]);
/** The newest protocol version this client speaks. */
export const PROTOCOL_VERSION = PROTOCOL_MAX;
export const CLIENT_NAME = "nanosandbox-typescript";

/** A structured error returned by the helper. */
export class NanosbError extends Error {
  constructor(code, message) {
    super(`${code}: ${message}`);
    this.code = code;
    this.message = message;
  }

  isNotFound() {
    return this.code === "not_found";
  }
}

/** Base64-encode bytes for the wire. */
export function b64(data) {
  return Buffer.from(data).toString("base64");
}

/** Base64-decode bytes from the wire. */
export function unb64(text) {
  return Buffer.from(text, "base64");
}

/**
 * Dial an endpoint, resolving once the connection is established.
 *
 * macOS/Linux: a Unix stream socket. `node:net`'s `connect()` returns the
 * socket immediately; the connection completes asynchronously via the
 * `connect`/`error` events.
 *
 * Windows: the named pipe the path maps to, after the server identity check
 * (`dialWindows`). A missing endpoint fails with ENOENT on every OS.
 * `platform` is injectable for tests.
 */
export async function dial(path, { platform = process.platform } = {}) {
  if (platform === "win32") return dialWindows(path);
  const sock = connect({ type: "unix", path });
  await new Promise((resolve, reject) => {
    sock.once("connect", resolve);
    sock.once("error", reject);
  });
  return sock;
}

/** What a write fails with when the other side has hung up. */
const HUNG_UP = new Set(["EPIPE", "ECONNRESET", "ENOTCONN", "EOF"]);

/** How long what the helper said before it hung up is waited for. */
const HANG_UP_WAIT_MS = 1000;

/**
 * Let a write that fails because the other side hung up fail only once all it sent
 * is read, or `waitMs` have passed. Node destroys a socket at a write's error, and
 * with it what is unread: the helper's reason. Later writes wait behind that one, so
 * their order, and an `end()` after them, stay as they are.
 */
export function readBeforeFailing(sock, waitMs = HANG_UP_WAIT_MS) {
  for (const name of ["_write", "_writev"]) {
    const write = sock[name];
    if (!write) continue;
    sock[name] = (...args) => {
      const done = args.pop();
      write.call(sock, ...args, (err) => {
        if (!err || !HUNG_UP.has(err.code) || sock.readableEnded || sock.destroyed) return done(err);
        const fail = () => {
          clearTimeout(timer);
          sock.off("end", fail);
          sock.off("close", fail);
          done(err);
        };
        const timer = setTimeout(fail, waitMs);
        sock.on("end", fail);
        sock.on("close", fail);
      });
    };
  }
  return sock;
}

/**
 * An event-driven line reader over a `node:net` Socket (or any object with
 * `on("data"|"end"|"close"|"error")`). `readLine()` resolves with the next line
 * (without the trailing newline) or `null` at EOF. `node:net`'s `read()` is
 * non-blocking (returns `null` when the buffer is empty), so lines are
 * assembled from `data` events instead.
 */
export function makeLineReader(sock) {
  let buf = Buffer.alloc(0);
  let eof = false;
  let error = null;
  const waiters = [];

  const pump = () => {
    while (waiters.length) {
      const idx = buf.indexOf(Buffer.from("\n"));
      if (idx >= 0) {
        const line = buf.subarray(0, idx).toString();
        buf = buf.subarray(idx + 1);
        waiters.shift()(line);
      } else if (eof) {
        const line = buf.toString();
        buf = Buffer.alloc(0);
        waiters.shift()(line.length ? line : null);
      } else {
        break;
      }
    }
  };

  sock.on("data", (data) => {
    buf = Buffer.concat([buf, data]);
    pump();
  });
  // Also when it was closed here: whoever waits for a line gets its end.
  for (const over of ["end", "close"]) {
    sock.on(over, () => {
      eof = true;
      pump();
    });
  }
  sock.on("error", (err) => {
    error = err;
    while (waiters.length) waiters.shift()(null);
  });

  return async function readLine() {
    // What came before an error is still there: the helper may have said why it
    // hung up.
    const idx = buf.indexOf(Buffer.from("\n"));
    if (idx >= 0) {
      const line = buf.subarray(0, idx).toString();
      buf = buf.subarray(idx + 1);
      return line;
    }
    if (error) throw error;
    if (eof) {
      const line = buf.toString();
      buf = Buffer.alloc(0);
      return line.length ? line : null;
    }
    return new Promise((resolve) => waiters.push(resolve));
  };
}

/** One negotiated connection: dial -> hello -> request -> response. */
export class Conn {
  constructor(path, clientName = CLIENT_NAME) {
    this._path = path;
    this._clientName = clientName;
    this._sock = null;
    this._readLine = null;
    this._closed = false;
    this.hello = null;
    /** The protocol version the helper negotiated ("1.0.0" or "1.1.0"). */
    this.protocol = null;
  }

  async open() {
    this._sock = readBeforeFailing(await dial(this._path));
    // Silence late socket errors so a peer reset cannot crash the process.
    this._sock.on?.("error", () => {});
    this._readLine = makeLineReader(this._sock);
    try {
      this.hello = await this._handshake();
    } catch (err) {
      this.close();
      throw err;
    }
    this.protocol = this.hello.protocol;
    return this;
  }

  async _handshake() {
    this.send({
      type: "hello",
      client: this._clientName,
      sdk_version: sdkVersion(),
      protocol_min: PROTOCOL_MIN,
      protocol_max: PROTOCOL_MAX,
      accept_unknown_capabilities: true,
    });
    const resp = await this.recv();
    if (resp.type !== "hello_ok") {
      throw new NanosbError(resp.code ?? "internal", resp.message ?? "bad handshake");
    }
    if (!SUPPORTED_PROTOCOLS.includes(resp.protocol)) {
      throw new NanosbError(
        "incompatible_version",
        `helper speaks ${resp.protocol}, client needs ${PROTOCOL_MIN}..${PROTOCOL_MAX}`,
      );
    }
    return resp;
  }

  send(message) {
    this._sock.write(JSON.stringify(message) + "\n");
  }

  async recv() {
    const line = await this._readLine();
    if (line === null) throw new NanosbError("transport", "connection closed");
    return JSON.parse(line);
  }

  async call(message) {
    this.send(message);
    return this.nextFrame();
  }

  /** The next frame; an `error` frame is thrown. */
  async nextFrame() {
    const resp = await this.recv();
    if (resp.type === "error") {
      throw new NanosbError(resp.code ?? "internal", resp.message ?? "");
    }
    return resp;
  }

  close() {
    if (this._closed) return;
    this._closed = true;
    const sock = this._sock;
    if (!sock) return;
    try {
      sock.destroySoon();
    } catch {
      // already closed
    }
  }
}