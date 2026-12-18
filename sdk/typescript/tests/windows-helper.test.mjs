// windows-helper.test.mjs — handshake against a real helper endpoint (any OS;
// on Windows a named pipe, identity-checked once per endpoint).
//
// Opt-in: set NANOSB_HELPER_SOCKET to the endpoint of a running helper, e.g.
//
//   nanosb-runtime serve --socket C:\Temp\nb\helper.sock          (Windows)
//   $env:NANOSB_HELPER_SOCKET = "C:\Temp\nb\helper.sock"
//   node --test sdk/typescript/tests/windows-helper.test.mjs
//
// The helper may run with an empty NANOSB_DEPS_DIR: only the hello handshake
// and `list` are exercised, which need no VM. The negotiated protocol must be
// 1.1.0 (set NANOSB_HELPER_PROTOCOL=1.0.0 for an older helper or the
// conformance harness). The test prints the first-connect latency (which on
// Windows includes starting the PowerShell identity checker and pinning the
// endpoint) next to a second connect (cached verification).
import { test } from "node:test";
import assert from "node:assert/strict";

import { Conn, SandboxClient } from "../nanosandbox/index.mjs";

const ENDPOINT = process.env.NANOSB_HELPER_SOCKET;
// nanosb-runtime negotiates 1.1.0; override for an older helper.
const PROTOCOL = process.env.NANOSB_HELPER_PROTOCOL || "1.1.0";
const SKIP = ENDPOINT ? false : "set NANOSB_HELPER_SOCKET to a running helper endpoint";

async function timedConnect() {
  const t0 = process.hrtime.bigint();
  const conn = await new Conn(ENDPOINT).open();
  const ms = Number(process.hrtime.bigint() - t0) / 1e6;
  return { conn, ms };
}

test("hello_ok, capabilities and connect latency", { skip: SKIP }, async () => {
  const first = await timedConnect();
  let second;
  try {
    const hello = first.conn.hello;
    assert.equal(hello.type, "hello_ok");
    assert.ok(["1.0.0", "1.1.0"].includes(hello.protocol), hello.protocol);
    assert.equal(first.conn.protocol, PROTOCOL);
    assert.ok((hello.capabilities ?? []).includes("lifecycle"));
  } finally {
    first.conn.close();
  }
  second = await timedConnect();
  second.conn.close();
  console.log(
    `first connect (incl. identity check): ${first.ms.toFixed(1)} ms; ` +
      `second connect (cached): ${second.ms.toFixed(1)} ms`,
  );
});

test("client list", { skip: SKIP }, async () => {
  const client = await SandboxClient.connect(ENDPOINT);
  assert.ok(client.capabilities().includes("lifecycle"));
  assert.equal(client.protocolVersion(), PROTOCOL);
  assert.ok(Array.isArray(await client.list()));
});
