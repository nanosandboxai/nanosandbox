// winpipe.test.mjs — the Windows named-pipe transport (protocol.md section 2.1).
//
// Runs on every OS. The pipe-name tests are pure. The checker, pin and dial
// tests use an in-process server on a real endpoint (a Unix socket, or a
// named pipe on Windows) and a Node stand-in for pipe-identity.ps1
// (fake-checker.mjs) that speaks the same line protocol.
import { test, after } from "node:test";
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { mkdtempSync, readFileSync, readdirSync, rmSync } from "node:fs";
import { createServer } from "node:net";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

import { dial } from "../nanosandbox/conn.mjs";
import { PIPE_IDENTITY_PS1 } from "../nanosandbox/pipe-identity.mjs";
import {
  PIPE_PREFIX,
  PipeIdentityChecker,
  PipeVerifier,
  dialWindows,
  isAbsoluteWindowsPath,
  normalizeEndpointPath,
  powershellCommand,
  windowsPipeName,
  windowsPowerShell,
} from "../nanosandbox/winpipe.mjs";
import { IS_WINDOWS, listenEndpoint } from "./endpoint.mjs";

const HERE = dirname(fileURLToPath(import.meta.url));
const REPO = join(HERE, "..", "..", "..");
const FAKE_CHECKER = join(HERE, "fake-checker.mjs");
const VECTORS = JSON.parse(
  readFileSync(join(REPO, "sdk", "conformance", "windows-endpoint-vectors.json"), "utf8"),
).vectors;

const tmpDirs = [];
after(() => {
  for (const d of tmpDirs) rmSync(d, { recursive: true, force: true });
});
function tempDir() {
  const d = mkdtempSync(join(tmpdir(), "nanosb-wp-"));
  tmpDirs.push(d);
  return d;
}

// ---------------------------------------------------------------------------
// Pipe name
// ---------------------------------------------------------------------------

test("pipe names match every vector", () => {
  assert.ok(VECTORS.length >= 15);
  for (const v of VECTORS) {
    assert.equal(normalizeEndpointPath(v.path), v.normalized, v.path);
    assert.equal(windowsPipeName(v.path), v.pipe, v.path);
  }
});

test("absolute paths per spec step 1", () => {
  for (const p of ["C:\\x", "c:/x", "\\\\server\\share\\x", "//server/share/x", "\\\\?\\C:\\x", "\\\\.\\pipe\\x"]) {
    assert.equal(isAbsoluteWindowsPath(p), true, p);
  }
  for (const p of ["helper.sock", ".\\x", "\\x", "/x", "C:x", "C:", "1:\\x", ""]) {
    assert.equal(isAbsoluteWindowsPath(p), false, p);
  }
});

test("relative paths resolve against the current directory", () => {
  const home = "C:\\Users\\alice\\.nanosandbox";
  const want = VECTORS[0].pipe; // C:\Users\alice\.nanosandbox\helper.sock
  assert.equal(windowsPipeName("helper.sock", home), want);
  assert.equal(windowsPipeName(".\\helper.sock", home), want);
  assert.equal(windowsPipeName("x\\..\\helper.sock", home), want);
  assert.equal(windowsPipeName("C:helper.sock", home), want);
  assert.equal(normalizeEndpointPath("\\x\\helper.sock", "D:\\data"), "d:\\x\\helper.sock");
  // Absolute paths are not collapsed (the last vector keeps its `..`).
  assert.equal(normalizeEndpointPath("C:\\a\\..\\b", home), "c:\\a\\..\\b");
});

test("lone surrogates hash as U+FFFD", () => {
  assert.equal(windowsPipeName("C:\\a\uD800b"), windowsPipeName("C:\\a\uFFFDb"));
});

test("pipe names have the nanosb prefix and 16 hex digits", () => {
  assert.match(windowsPipeName("C:\\x"), /^\\\\\.\\pipe\\nanosb-[0-9a-f]{16}$/);
  assert.ok(windowsPipeName("C:\\x").startsWith(PIPE_PREFIX));
});

// ---------------------------------------------------------------------------
// Embedded checker and its command line
// ---------------------------------------------------------------------------

test("embedded pipe-identity.ps1 matches scripts/sdk/pipe-identity.ps1", () => {
  const onDisk = readFileSync(join(REPO, "scripts", "sdk", "pipe-identity.ps1"), "utf8");
  const lf = (s) => s.replaceAll("\r\n", "\n");
  assert.equal(lf(PIPE_IDENTITY_PS1), lf(onDisk));
  assert.ok(/^[\x00-\x7f]*$/.test(PIPE_IDENTITY_PS1), "Windows PowerShell reads BOM-less scripts as ANSI");
});

test("checker runs under Windows PowerShell", () => {
  assert.equal(
    windowsPowerShell({ SystemRoot: "D:\\Win\\" }),
    "D:\\Win\\System32\\WindowsPowerShell\\v1.0\\powershell.exe",
  );
  assert.equal(
    windowsPowerShell({}),
    "C:\\Windows\\System32\\WindowsPowerShell\\v1.0\\powershell.exe",
  );
  const [exe, args] = powershellCommand("C:\\t\\p.ps1", { SYSTEMROOT: "C:\\Windows" });
  assert.equal(exe, "C:\\Windows\\System32\\WindowsPowerShell\\v1.0\\powershell.exe");
  assert.deepEqual(args, ["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-File", "C:\\t\\p.ps1"]);
});

// ---------------------------------------------------------------------------
// PipeIdentityChecker (line protocol, restarts, failures)
// ---------------------------------------------------------------------------

function fakeChecker(mode, opts = {}) {
  return new PipeIdentityChecker({
    command: (script) => [process.execPath, mode ? [FAKE_CHECKER, script, mode] : [FAKE_CHECKER, script]],
    ...opts,
  });
}

function pipeIdTempDirs() {
  return readdirSync(tmpdir()).filter((n) => n.startsWith("nanosb-pipeid-"));
}

test("checker answers ok / deny in order and ignores host noise", async () => {
  const before = new Set(pipeIdTempDirs());
  const checker = fakeChecker();
  try {
    const answers = await Promise.all([
      checker.check(`${PIPE_PREFIX}0000000000000001`),
      checker.check(`${PIPE_PREFIX}deny`),
      checker.check(`${PIPE_PREFIX}0000000000000002`),
    ]);
    assert.equal(answers[0], "ok");
    assert.match(answers[1], /^deny named pipe .* is served by another user/);
    assert.equal(answers[2], "ok");
    assert.equal(await checker.check(`${PIPE_PREFIX}0000000000000003`), "ok");
    assert.equal(checker.starts, 1, "one process serves every check");
    // The temp script is removed once the checker is ready.
    assert.deepEqual(pipeIdTempDirs().filter((n) => !before.has(n)), []);
  } finally {
    checker.close();
  }
});

test("checker that dies fails closed and restarts on the next check", async () => {
  const checker = fakeChecker();
  try {
    assert.equal(await checker.check("a"), "ok");
    await assert.rejects(checker.check("crash"), /pipe identity checker .* is unavailable: exited/);
    assert.equal(await checker.check("b"), "ok");
    assert.equal(checker.starts, 2);
  } finally {
    checker.close();
  }
});

test("checker that cannot start reports the cause", async () => {
  const missing = new PipeIdentityChecker({ command: () => [join(tempDir(), "no-powershell.exe"), []] });
  await assert.rejects(missing.check("a"), /is unavailable: .*ENOENT/);
  const dies = fakeChecker("die");
  await assert.rejects(dies.check("a"), /is unavailable: exited \(code 1\): Add-Type : Cannot add type/);
  const slow = fakeChecker("slow", { startTimeoutMs: 300 });
  await assert.rejects(slow.check("a"), /is unavailable: did not start within 300 ms/);
});

test("checker request timeout fails closed", async () => {
  const checker = fakeChecker(undefined, { requestTimeoutMs: 300 });
  try {
    await assert.rejects(checker.check("hang"), /no answer for hang within 300 ms/);
    assert.equal(await checker.check("c"), "ok");
  } finally {
    checker.close();
  }
});

// ---------------------------------------------------------------------------
// PipeVerifier and dialWindows against a live endpoint
// ---------------------------------------------------------------------------

/** A real endpoint (Unix socket / named pipe) recording what each connection sends. */
async function startServer() {
  const path = join(tempDir(), "helper.sock");
  const received = [];
  const server = createServer((conn) => {
    conn.on("data", (d) => received.push(d.toString()));
    conn.on("error", () => {});
  });
  const ep = await listenEndpoint(server, path);
  return { path, pipe: pipeOf(path), received, ep };
}

// The name a test dials: the real pipe name on Windows, the socket path elsewhere.
const pipeOf = (path) => (IS_WINDOWS ? windowsPipeName(path) : path);

class CountingChecker {
  constructor(answer = "ok") {
    this.answer = answer;
    this.calls = [];
  }
  async check(pipe) {
    this.calls.push(pipe);
    await new Promise((r) => setTimeout(r, 20));
    if (this.answer instanceof Error) throw this.answer;
    return this.answer;
  }
}

const waitFor = async (cond, ms = 3000) => {
  const deadline = Date.now() + ms;
  while (!cond()) {
    if (Date.now() > deadline) throw new Error("condition not reached");
    await new Promise((r) => setTimeout(r, 10));
  }
};

test("verifier checks once per endpoint, shares concurrent checks, caches while pinned", async () => {
  const srv = await startServer();
  const checker = new CountingChecker();
  const verifier = new PipeVerifier({ checker });
  try {
    const entries = await Promise.all([1, 2, 3].map(() => verifier.ensure(srv.pipe)));
    assert.equal(checker.calls.length, 1);
    assert.ok(entries.every((e) => e === entries[0]));
    assert.ok(verifier.verified(srv.pipe));
    await verifier.ensure(srv.pipe);
    assert.equal(checker.calls.length, 1, "cached while the pin is open");
    assert.equal(srv.ep.connections(), 1, "one idle pin");

    // The helper goes away (every connection closes): the cache entry drops.
    srv.ep.close();
    await waitFor(() => !verifier.verified(srv.pipe));
    assert.equal(verifier.isLive(entries[0]), false);
    assert.deepEqual(srv.received, [], "a pin never carries data");
  } finally {
    srv.ep.close();
  }
});

test("verifier re-checks after the pin ends", async () => {
  const srv = await startServer();
  const checker = new CountingChecker();
  const verifier = new PipeVerifier({ checker });
  try {
    // Client side: a destroyed pin is not reused, even before its 'close'.
    const entry = await verifier.ensure(srv.pipe);
    entry.pin.destroy();
    assert.equal(verifier.verified(srv.pipe), false);
    const second = await verifier.ensure(srv.pipe);
    assert.equal(checker.calls.length, 2);
    assert.notEqual(second, entry);
    // Server side: the helper drops the pin (EOF).
    await waitFor(() => srv.ep.connections() === 1);
    srv.ep.dropAll();
    await waitFor(() => !verifier.verified(srv.pipe));
    await verifier.ensure(srv.pipe);
    assert.equal(checker.calls.length, 3);
  } finally {
    srv.ep.close();
  }
});

test("verifier denies with EACCES naming the pipe and caches nothing", async () => {
  const srv = await startServer();
  const checker = new CountingChecker("deny named pipe X is served by another user (S-1-5-21-1)");
  const verifier = new PipeVerifier({ checker });
  try {
    await assert.rejects(verifier.ensure(srv.pipe), (e) => {
      assert.equal(e.code, "EACCES");
      assert.equal(e.address, srv.pipe);
      assert.ok(e.message.includes(srv.pipe));
      assert.match(e.message, /server identity check failed: named pipe X is served by another user/);
      return true;
    });
    assert.equal(verifier.verified(srv.pipe), false);
    await assert.rejects(verifier.ensure(srv.pipe), { code: "EACCES" });
    assert.equal(checker.calls.length, 2, "a denial is not cached");
    await waitFor(() => srv.ep.connections() === 0); // the pins were closed
  } finally {
    srv.ep.close();
  }
});

test("verifier fails closed when the checker is unavailable", async () => {
  const srv = await startServer();
  const verifier = new PipeVerifier({ checker: new CountingChecker(new Error("powershell.exe missing")) });
  try {
    await assert.rejects(verifier.ensure(srv.pipe), (e) => {
      assert.equal(e.code, "EACCES");
      assert.match(e.message, /cannot verify the server of the named pipe: powershell.exe missing/);
      return true;
    });
  } finally {
    srv.ep.close();
  }
});

test("dialWindows: missing endpoint file is ENOENT without touching the pipe", async () => {
  const checker = new CountingChecker();
  let pins = 0;
  const verifier = new PipeVerifier({ checker, openPin: async () => (pins++, null) });
  const path = join(tempDir(), "helper.sock");
  await assert.rejects(dialWindows(path, { verifier, pipeNameOf: pipeOf }), (e) => {
    assert.equal(e.code, "ENOENT");
    assert.equal(e.syscall, "connect");
    assert.equal(e.address, path);
    return true;
  });
  assert.equal(pins, 0);
  assert.equal(checker.calls.length, 0);
  // conn.dial takes the same path on win32.
  await assert.rejects(dial(path, { platform: "win32" }), { code: "ENOENT" });
});

test("dialWindows connects only after verification and reuses it", async () => {
  const srv = await startServer();
  const checker = new CountingChecker();
  const verifier = new PipeVerifier({ checker });
  try {
    const a = await dialWindows(srv.path, { verifier, pipeNameOf: pipeOf });
    const b = await dialWindows(srv.path, { verifier, pipeNameOf: pipeOf });
    assert.equal(checker.calls.length, 1);
    assert.deepEqual(checker.calls, [srv.pipe]);
    a.write("hello\n");
    await waitFor(() => srv.received.length === 1);
    assert.equal(srv.ep.connections(), 3, "pin + two request connections");
    a.destroy();
    b.destroy();
  } finally {
    srv.ep.close();
  }
});

test("dialWindows never opens a request connection to a denied server", async () => {
  const srv = await startServer();
  let requests = 0;
  const verifier = new PipeVerifier({ checker: new CountingChecker("deny nope") });
  try {
    await assert.rejects(
      dialWindows(srv.path, {
        verifier,
        pipeNameOf: pipeOf,
        connectPipe: async () => {
          requests++;
        },
      }),
      { code: "EACCES" },
    );
    assert.equal(requests, 0);
  } finally {
    srv.ep.close();
  }
});

test("dialWindows re-verifies when the pin dies while connecting", async () => {
  const srv = await startServer();
  const checker = new CountingChecker();
  const verifier = new PipeVerifier({ checker });
  let first = true;
  try {
    const sock = await dialWindows(srv.path, {
      verifier,
      pipeNameOf: pipeOf,
      connectPipe: async (pipe) => {
        if (first) {
          first = false;
          (await verifier.ensure(pipe)).pin.destroy(); // the helper restarted
        }
        const { connectPath } = await import("../nanosandbox/winpipe.mjs");
        return connectPath(pipe);
      },
    });
    assert.equal(checker.calls.length, 2);
    assert.ok(verifier.verified(srv.pipe));
    sock.destroy();
  } finally {
    srv.ep.close();
  }
});

test("pins and an idle checker do not keep the process alive", async () => {
  const srv = await startServer();
  try {
    const url = (f) => pathToFileURL(join(HERE, "..", "nanosandbox", f)).href;
    const code = `
      import { PipeIdentityChecker, PipeVerifier, dialWindows, windowsPipeName } from ${JSON.stringify(url("winpipe.mjs"))};
      const checker = new PipeIdentityChecker({
        command: (s) => [process.execPath, [${JSON.stringify(FAKE_CHECKER)}, s]],
      });
      const verifier = new PipeVerifier({ checker });
      const pipeNameOf = (p) => (process.platform === "win32" ? windowsPipeName(p) : p);
      const sock = await dialWindows(${JSON.stringify(srv.path)}, { verifier, pipeNameOf });
      sock.destroy();
      console.log("verified=" + verifier.verified(pipeNameOf(${JSON.stringify(srv.path)})) + " starts=" + checker.starts);
    `;
    const child = spawn(process.execPath, ["--input-type=module", "-e", code], { stdio: ["ignore", "pipe", "pipe"] });
    let out = "";
    let err = "";
    child.stdout.on("data", (d) => (out += d));
    child.stderr.on("data", (d) => (err += d));
    const exitCode = await new Promise((resolve, reject) => {
      const t = setTimeout(() => {
        child.kill();
        reject(new Error(`child kept running: ${out} ${err}`));
      }, 15000);
      child.on("exit", (c) => {
        clearTimeout(t);
        resolve(c);
      });
    });
    assert.equal(exitCode, 0, err);
    assert.equal(out.trim(), "verified=true starts=1");
    await waitFor(() => srv.ep.connections() === 0); // its pin closed with it
  } finally {
    srv.ep.close();
  }
});
