// The smoke test: most verbs once, through `ManagedRuntime`, on a real sandbox.
// The exact checks are in the live corpus (live.test.mjs).
//
// Opt-in: without NANOSB_E2E=1 it stays out of the unit run. With it, a missing
// helper or image is a failure, never a skip. NANOSB_TEST_IMAGE sets the image.
//
//   NANOSB_E2E=1 node --test sdk/typescript/tests/e2e.test.mjs

import { test } from "node:test";
import assert from "node:assert/strict";
import { join } from "node:path";

import { SandboxClient } from "../nanosandbox/index.mjs";
import { ManagedRuntime } from "../nanosandbox/runtime.mjs";
import { IMAGE, SKIP, boxLogs, cleanUp, helperBin, limited } from "./live.mjs";

test("live microVM smoke", { skip: SKIP }, async () => {
  helperBin();
  const name = `tssmoke${process.pid}`;
  const rt = await ManagedRuntime.start();
  try {
    await limited("the smoke test", 180, () => smoke(rt, name));
  } catch (err) {
    assert.fail(`${err.stack}${boxLogs([name])}`);
  } finally {
    try {
      await limited("clean up", 60, () => cleanUp(rt.socket, name));
    } finally {
      await rt.close();
    }
  }
});

async function smoke(rt, name) {
  const client = await SandboxClient.connect(rt.socket);
  assert.ok(client.capabilities().length > 0);

  const box = await client.create({
    image: IMAGE,
    name,
    cpus: 1,
    memory_mb: 256,
    detached: true,
  });
  assert.equal(await box.state(), "running");

  const info = await client.get(name);
  assert.equal(info.name, name);
  assert.equal(info.state, "running");

  const out = await box.exec("echo", ["hello-from-live"]);
  assert.equal(out.exit_code, 0);
  assert.equal(out.stdout.trim(), "hello-from-live");

  await box.fsWrite("/tmp/live-conformance", Buffer.from("written-by-live"));
  assert.equal(await box.fsReadToString("/tmp/live-conformance"), "written-by-live");
  assert.equal(await box.fsExists("/tmp/live-conformance"), true);
  await box.fsMkdir("/tmp/live-conformance-dir", true);
  const stat = await box.fsStat("/tmp/live-conformance-dir");
  assert.equal((stat.stat || stat).is_dir, true);

  assert.ok((await box.logs(10)).length > 0);
  assert.ok((await box.metrics()).disk_used_bytes > 0);
  assert.ok((await client.list(true)).some((s) => s.name === name));

  // ── exec_stream: streamed stdout + exit code ───────────────────────
  let streamOut = "";
  const code = await box.execStream({ command: "echo", args: ["hello-stream"] }, (ev) => {
    if (ev.event === "stdout") streamOut += ev.data;
  });
  assert.equal(code, 0);
  assert.equal(streamOut.trim(), "hello-stream");

  // ── shell: buffered shell script ───────────────────────────────────
  const sh = await box.shell("echo hello-shell");
  assert.equal(sh.exit_code, 0);
  assert.equal(sh.stdout.trim(), "hello-shell");

  // ── attach: open the console session via the helper ────────────────
  const session = await box.attachSession();
  session.close();

  await box.secretSet("LIVE_TOKEN", "s3cr3t");
  const secrets = await box.secretList();
  assert.ok(secrets.some((s) => s.key === "LIVE_TOKEN"));
  assert.ok(secrets.every((s) => s.value == null || s.value === ""));
  await box.secretRemove("LIVE_TOKEN");

  await box.pause();
  assert.equal(await box.state(), "running");
  await box.resume();
  assert.equal((await box.exec("echo", ["after-resume"])).stdout.trim(), "after-resume");

  const vol = `${name}-vol`;
  await box.volumeCreate(vol, join(rt.dir, "vol-data"));
  assert.ok((await box.volumeList()).some((v) => v.name === vol));
  await box.volumeRemove(vol);

  const snap = await box.snapshotCreate();
  assert.ok((await client.snapshots()).some((s) => s.id === snap.id));
  await box.snapshotRestore(snap.id, `${name}-restored`);
  await box.snapshotRemove(snap.id);
  await client.sandbox(`${name}-restored`).remove(true);

  await box.stop(true);
  await client.sandbox(name).remove(true);
  assert.ok(!(await client.list(true)).some((s) => s.name === name));
}
