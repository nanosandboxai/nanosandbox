// winpipe.mjs — the Windows named-pipe transport (docs/protocol/protocol.md
// section 2.1).
//
// On Windows a helper endpoint path (`helper.sock`, the `--socket` of
// `nanosb-runtime serve`, the path printed by `nanosb-conformance`) names a
// named pipe instead of a Unix socket. This module
//
// * maps an endpoint path to its pipe name (`windowsPipeName`; pure JS, works
//   and is tested on every OS),
// * checks that the pipe's server runs as the same Windows user before any
//   byte is written. Node cannot call the Win32 functions of the check on its
//   own handle, so it runs them through the PowerShell checker
//   (`pipe-identity.ps1`, embedded in pipe-identity.mjs) once per endpoint
//   per process, and keeps the answer only while a "pin" connection to the
//   pipe stays open (`PipeVerifier`), and
// * dials a verified endpoint (`dialWindows`).
//
// Every OS dependency (the endpoint-file check, the pipe-name mapping, the
// connect, the checker command) is injectable, so the logic is exercised on
// macOS/Linux by the unit tests with Unix sockets standing in for pipes.

import { spawn } from "node:child_process";
import { createHash } from "node:crypto";
import { existsSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { connect } from "node:net";
import { tmpdir } from "node:os";
import { join, win32 } from "node:path";
import { getSystemErrorMap } from "node:util";

import { PIPE_IDENTITY_PS1 } from "./pipe-identity.mjs";

/** Every nanosandbox pipe name starts with this. */
export const PIPE_PREFIX = "\\\\.\\pipe\\nanosb-";

/** How long a dial waits while every pipe instance is busy (spec: 5 s). */
export const BUSY_WAIT_MS = 5000;

/** How long Windows PowerShell may take to start the checker (Add-Type compiles C#). */
export const CHECKER_START_TIMEOUT_MS = 60_000;

/** How long one checker answer may take (the checker itself waits <= 5 s on busy pipes). */
export const CHECKER_REQUEST_TIMEOUT_MS = 30_000;

// ---------------------------------------------------------------------------
// Pipe name (pure, every OS)
// ---------------------------------------------------------------------------

/**
 * Spec 2.1 step 1: after reading `/` as `\`, a path is absolute when it starts
 * with `\\` (UNC, `\\?\`, `\\.\`) or with a drive letter, `:` and a separator.
 */
export function isAbsoluteWindowsPath(path) {
  const s = path.replaceAll("/", "\\");
  if (s.startsWith("\\\\")) return true;
  return s.length >= 3 && /^[A-Za-z]$/.test(s[0]) && s[1] === ":" && s[2] === "\\";
}

/**
 * The string whose SHA-256 names the pipe (spec 2.1 steps 1-4). Absolute
 * paths are used verbatim (no `.`/`..` collapsing); relative paths are
 * resolved like `GetFullPathNameW` against `cwd` (default: the current
 * directory) with `path.win32.resolve`.
 */
export function normalizeEndpointPath(path, cwd) {
  let s = String(path);
  if (!isAbsoluteWindowsPath(s)) {
    s = cwd === undefined ? win32.resolve(s) : win32.resolve(cwd, s);
  }
  s = s.replaceAll("/", "\\");
  if (s.startsWith("\\\\?\\UNC\\")) s = "\\\\" + s.slice("\\\\?\\UNC\\".length);
  else if (s.startsWith("\\\\?\\")) s = s.slice("\\\\?\\".length);
  // toLowerCase is the Unicode default full lowercase mapping (final sigma,
  // U+0130 -> i + U+0307), the same as Rust's str::to_lowercase.
  return s.toLowerCase();
}

/**
 * The named pipe `\\.\pipe\nanosb-<h>` for an endpoint path: `<h>` is the
 * first 16 hex characters of the SHA-256 of the UTF-8 normalised path (lone
 * surrogates encode as U+FFFD, like Rust's `to_string_lossy`).
 */
export function windowsPipeName(path, cwd) {
  const norm = normalizeEndpointPath(path, cwd);
  const digest = createHash("sha256").update(Buffer.from(norm, "utf8")).digest("hex");
  return PIPE_PREFIX + digest.slice(0, 16);
}

// ---------------------------------------------------------------------------
// Errors shaped like Node's system errors
// ---------------------------------------------------------------------------

function uvErrno(name) {
  for (const [errno, [n]] of getSystemErrorMap()) if (n === name) return errno;
  return undefined;
}

/** A Node-style system error (`code`, `errno`, `syscall`, `address`). */
export function systemError(code, address, detail) {
  const err = new Error(`connect ${code} ${address}${detail ? `: ${detail}` : ""}`);
  err.code = code;
  err.errno = uvErrno(code);
  err.syscall = "connect";
  err.address = address;
  return err;
}

// ---------------------------------------------------------------------------
// Connecting (a pipe on Windows; any `net.connect` path in tests)
// ---------------------------------------------------------------------------

/**
 * `net.connect` to `path`, resolving once connected. libuv retries a busy
 * pipe on its own; the dial is bounded to `timeoutMs` and then fails with
 * ETIMEDOUT.
 */
export function connectPath(path, { timeoutMs = BUSY_WAIT_MS, allowHalfOpen = false } = {}) {
  return new Promise((resolve, reject) => {
    const sock = connect({ path, allowHalfOpen });
    let timer = null;
    if (timeoutMs) {
      timer = setTimeout(() => {
        sock.destroy();
        reject(systemError("ETIMEDOUT", path, `every instance stayed busy for ${timeoutMs} ms`));
      }, timeoutMs);
    }
    sock.once("connect", () => {
      if (timer) clearTimeout(timer);
      resolve(sock);
    });
    // Left attached (as `dial` always did): it also swallows late errors.
    sock.once("error", (err) => {
      if (timer) clearTimeout(timer);
      reject(err);
    });
  });
}

// ---------------------------------------------------------------------------
// The PowerShell checker process
// ---------------------------------------------------------------------------

/** `%SystemRoot%\System32\WindowsPowerShell\v1.0\powershell.exe`. */
export function windowsPowerShell(env = process.env) {
  const root = env.SystemRoot || env.SYSTEMROOT || "C:\\Windows";
  return root.replace(/[\\/]+$/, "") + "\\System32\\WindowsPowerShell\\v1.0\\powershell.exe";
}

/** The command line that runs a PowerShell script file: `[exe, args]`. */
export function powershellCommand(script, env = process.env) {
  return [
    windowsPowerShell(env),
    ["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-File", script],
  ];
}

function removeDir(dir) {
  try {
    rmSync(dir, { recursive: true, force: true });
  } catch {
    // still open (Windows); the OS temp cleanup removes it
  }
}

function setRef(stream, on) {
  if (!stream) return;
  if (on) stream.ref?.();
  else stream.unref?.();
}

/**
 * One long-lived `pipe-identity.ps1` process answering "ok" / "deny <reason>"
 * per pipe name. Started lazily on the first `check`; restarted on the next
 * `check` after it dies. It never keeps the event loop alive while idle: the
 * child and its stdio are referenced only while a start or a request is
 * pending. It exits on its own when this process exits (its stdin closes).
 *
 * Options (for tests): `command(scriptPath) -> [exe, args]`, `script` (the
 * script text written to the temp file), `startTimeoutMs`, `requestTimeoutMs`.
 */
export class PipeIdentityChecker {
  constructor({
    command = (script) => powershellCommand(script),
    script = PIPE_IDENTITY_PS1,
    startTimeoutMs = CHECKER_START_TIMEOUT_MS,
    requestTimeoutMs = CHECKER_REQUEST_TIMEOUT_MS,
  } = {}) {
    this._command = command;
    this._script = script;
    this._startTimeoutMs = startTimeoutMs;
    this._requestTimeoutMs = requestTimeoutMs;
    this._st = null;
    /** Number of processes started so far (tests and diagnostics). */
    this.starts = 0;
  }

  /** Resolves with the checker's answer line ("ok" or "deny <reason>"). */
  async check(pipe) {
    const st = this._st && !this._st.dead ? this._st : this._start();
    await st.ready;
    if (st.dead) throw st.error;
    return new Promise((resolve, reject) => {
      const req = { resolve, reject, timer: null };
      req.timer = setTimeout(
        () => this._fail(st, new Error(`no answer for ${pipe} within ${this._requestTimeoutMs} ms`)),
        this._requestTimeoutMs,
      );
      st.queue.push(req);
      this._updateRef(st);
      st.child.stdin.write(pipe + "\n");
    });
  }

  /** Stops the checker process (it is also stopped by process exit). */
  close() {
    if (this._st) this._fail(this._st, new Error("checker closed"));
  }

  _start() {
    this.starts += 1;
    const dir = mkdtempSync(join(tmpdir(), "nanosb-pipeid-"));
    const scriptPath = join(dir, "pipe-identity.ps1");
    const st = {
      child: null,
      dir,
      queue: [],
      started: false,
      dead: false,
      error: null,
      stderr: "",
      noise: "",
      ready: null,
      readyResolve: null,
      startTimer: null,
    };
    this._st = st;
    st.ready = new Promise((resolve) => {
      st.readyResolve = resolve;
    });
    try {
      writeFileSync(scriptPath, this._script);
      const [exe, args] = this._command(scriptPath);
      st.child = spawn(exe, args, { stdio: ["pipe", "pipe", "pipe"], windowsHide: true });
    } catch (err) {
      this._fail(st, err);
      return st;
    }
    const child = st.child;
    child.on("error", (err) => this._fail(st, err));
    child.on("close", (code, signal) =>
      this._fail(st, new Error(`exited (${signal ?? `code ${code}`})`)),
    );
    child.stdin.on("error", () => {}); // EPIPE after a crash; 'close' reports it
    child.stderr.setEncoding("utf8");
    child.stderr.on("data", (d) => {
      st.stderr = (st.stderr + d).slice(-2000);
    });
    let buf = "";
    child.stdout.setEncoding("utf8");
    child.stdout.on("data", (d) => {
      buf += d;
      let idx;
      while ((idx = buf.indexOf("\n")) >= 0) {
        const line = buf.slice(0, idx).replace(/\r$/, "").trim();
        buf = buf.slice(idx + 1);
        this._onLine(st, line);
      }
    });
    st.startTimer = setTimeout(
      () => this._fail(st, new Error(`did not start within ${this._startTimeoutMs} ms`)),
      this._startTimeoutMs,
    );
    return st;
  }

  _onLine(st, line) {
    if (st.dead) return;
    if (!st.started) {
      if (line === "ready") {
        st.started = true;
        clearTimeout(st.startTimer);
        // PowerShell has parsed the -File script; the temp copy is not needed.
        removeDir(st.dir);
        st.readyResolve();
        this._updateRef(st);
      } else if (line) {
        st.noise = (st.noise + line + "\n").slice(-2000);
      }
      return;
    }
    // Only answer lines count; anything else (a host warning) is ignored.
    if (line !== "ok" && !line.startsWith("deny")) {
      if (line) st.noise = (st.noise + line + "\n").slice(-2000);
      return;
    }
    const req = st.queue.shift();
    if (!req) return;
    clearTimeout(req.timer);
    req.resolve(line);
    this._updateRef(st);
  }

  _updateRef(st) {
    if (!st.child || st.dead) return;
    const busy = !st.started || st.queue.length > 0;
    if (busy) st.child.ref();
    else st.child.unref();
    setRef(st.child.stdin, busy);
    setRef(st.child.stdout, busy);
    setRef(st.child.stderr, busy);
  }

  _fail(st, cause) {
    if (st.dead) return;
    st.dead = true;
    if (this._st === st) this._st = null;
    clearTimeout(st.startTimer);
    const detail = (st.stderr.trim() || st.noise.trim()).replace(/\s+/g, " ").slice(-500);
    st.error = new Error(
      `the pipe identity checker (Windows PowerShell, pipe-identity.ps1) is unavailable: ` +
        `${cause?.message ?? cause}${detail ? `: ${detail}` : ""}`,
    );
    st.error.cause = cause;
    removeDir(st.dir);
    if (st.child) {
      try {
        st.child.kill();
      } catch {
        // already gone
      }
      // A dead child must not hold the loop open while its pipes drain.
      st.child.unref();
      setRef(st.child.stdin, false);
      setRef(st.child.stdout, false);
      setRef(st.child.stderr, false);
    }
    st.readyResolve();
    for (const req of st.queue.splice(0)) {
      clearTimeout(req.timer);
      req.reject(st.error);
    }
  }
}

// ---------------------------------------------------------------------------
// Pins and the per-endpoint verification cache
// ---------------------------------------------------------------------------

/**
 * Verifies pipe servers once per endpoint per process (spec 2.1, "once per
 * endpoint per process, pinned"):
 *
 * 1. open a pin: a connection that never carries data, stays open, and does
 *    not keep the process alive;
 * 2. ask the checker about the pipe name;
 * 3. cache "verified" while the pin is open; its EOF, error or close drops
 *    the entry and the next dial repeats 1-3.
 *
 * Concurrent `ensure` calls for one pipe share a single verification.
 * `checker` has `check(pipe) -> Promise<"ok" | "deny <reason>">`;
 * `openPin(pipe) -> Promise<net.Socket>` (tests inject Unix sockets).
 */
export class PipeVerifier {
  constructor({ checker, openPin } = {}) {
    this._checker = checker ?? new PipeIdentityChecker();
    this._openPin = openPin ?? ((pipe) => connectPath(pipe, { allowHalfOpen: true }));
    this._entries = new Map();
  }

  /** Resolves with a token for `isLive` once `pipe` is verified; rejects with EACCES on deny. */
  ensure(pipe) {
    const cur = this._entries.get(pipe);
    // In flight: share it. Verified: reuse it only while its pin is live.
    if (cur && (!cur.verified || this.isLive(cur))) return cur.promise;
    if (cur) this._drop(cur);
    const entry = { pipe, pin: null, alive: true, verified: false, promise: null };
    entry.promise = this._verify(entry);
    this._entries.set(pipe, entry);
    entry.promise.catch(() => this._drop(entry));
    return entry.promise;
  }

  /** True while `entry`'s pin is open and verified (checked after each request dial). */
  isLive(entry) {
    return (
      !!entry &&
      entry.verified &&
      entry.alive &&
      !!entry.pin &&
      !entry.pin.destroyed &&
      this._entries.get(entry.pipe) === entry
    );
  }

  /** Whether a live, verified pin exists for `pipe` (diagnostics and tests). */
  verified(pipe) {
    return this.isLive(this._entries.get(pipe));
  }

  _drop(entry) {
    entry.alive = false;
    if (this._entries.get(entry.pipe) === entry) this._entries.delete(entry.pipe);
    if (entry.pin && !entry.pin.destroyed) entry.pin.destroy();
  }

  async _verify(entry) {
    const pipe = entry.pipe;
    const pin = await this._openPin(pipe);
    entry.pin = pin;
    // Mark the entry dead first, then close the handle: the pin handle is
    // open whenever `alive` is true, so the pipe object cannot have been
    // replaced while `isLive` says yes.
    const drop = () => this._drop(entry);
    pin.on("end", drop);
    pin.on("close", drop);
    pin.on("error", drop);
    pin.on("data", () => {}); // a pin never expects data; keep reading for EOF
    pin.resume();
    pin.unref();
    if (pin.destroyed) drop();

    let answer;
    try {
      answer = await this._checker.check(pipe);
    } catch (err) {
      this._drop(entry);
      const e = systemError("EACCES", pipe, `cannot verify the server of the named pipe: ${err.message}`);
      e.cause = err;
      throw e;
    }
    if (answer !== "ok") {
      this._drop(entry);
      const reason = answer.replace(/^deny\s*/, "") || "denied";
      throw systemError("EACCES", pipe, `server identity check failed: ${reason}`);
    }
    if (!entry.alive) {
      throw systemError("ECONNRESET", pipe, "the endpoint closed while its server was being verified");
    }
    entry.verified = true;
    return entry;
  }
}

let defaultVerifierInstance = null;

/** The process-wide verifier (one checker process, one pin per endpoint). */
export function defaultVerifier() {
  if (!defaultVerifierInstance) defaultVerifierInstance = new PipeVerifier();
  return defaultVerifierInstance;
}

// ---------------------------------------------------------------------------
// Dial
// ---------------------------------------------------------------------------

/**
 * Dials the endpoint `path` on Windows:
 *
 * 1. no file at `path` -> ENOENT (as for a missing Unix socket), without
 *    opening the pipe;
 * 2. map `path` to its pipe name;
 * 3. make sure a live, verified pin exists for it (EACCES on deny or when the
 *    checker is unavailable);
 * 4. `net.connect` the pipe (bounded to 5 s while busy) and keep the
 *    connection only if the pin was still live once it connected.
 *
 * Options (tests): `exists`, `pipeNameOf`, `verifier`, `connectPipe`.
 */
export async function dialWindows(path, opts = {}) {
  const exists = opts.exists ?? existsSync;
  const pipeNameOf = opts.pipeNameOf ?? ((p) => windowsPipeName(p));
  const verifier = opts.verifier ?? defaultVerifier();
  const connectPipe = opts.connectPipe ?? ((pipe) => connectPath(pipe));
  const p = String(path);
  for (let attempt = 1; ; attempt++) {
    if (!exists(p)) throw systemError("ENOENT", p);
    const pipe = pipeNameOf(p);
    const entry = await verifier.ensure(pipe);
    const sock = await connectPipe(pipe);
    if (verifier.isLive(entry)) return sock;
    sock.destroy();
    if (attempt >= 3) {
      throw systemError("ECONNRESET", pipe, "the endpoint kept restarting while connecting");
    }
  }
}
