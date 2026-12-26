// The first use of the SDK on a computer without the runtime: from an empty
// NANOSB_HOME, `ManagedRuntime` downloads the bundle, checks it, installs it
// and starts it, and one command runs in a sandbox.
//
// Opt-in like the other live tests. NANOSB_LIVE_BUNDLE_URL is a web server
// with `v<version>/nanosandbox-runtime-<os>-<arch>.*` and its `.sha256`, as in
// a release; scripts/sdk/live.py builds the bundle and serves it.

import { test } from "node:test";
import assert from "node:assert/strict";
import { existsSync, mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

import { SandboxClient } from "../nanosandbox/index.mjs";
import { ManagedRuntime, findRuntimeBin, runtimeBinName } from "../nanosandbox/runtime.mjs";
import { CREATE_LIMIT, IMAGE, SKIP, boxLogs, cleanUp, limited, resultOf } from "./live.mjs";

test("first use: download, install, start and run", { skip: SKIP }, async (t) => {
  const url = process.env.NANOSB_LIVE_BUNDLE_URL;
  assert.ok(url, "NANOSB_LIVE_BUNDLE_URL is not set (scripts/sdk/live.py sets it)");
  // Short: the sockets of a sandbox are below it.
  const home = mkdtempSync(join(tmpdir(), "nsb-"));
  t.after(() => rmSync(home, { recursive: true, force: true, maxRetries: 5 }));
  for (const key of Object.keys(process.env)) if (key.startsWith("NANOSB_")) delete process.env[key];
  process.env.NANOSB_HOME = home;
  process.env.NANOSB_RUNTIME_URL = url;
  assert.equal(findRuntimeBin(), null, "this helper would be used, and nothing installed");

  const installed = join(home, "bin", runtimeBinName());
  process.env.NANOSB_RUNTIME_SHA256 = "0".repeat(64);
  await assert.rejects(limited("a bundle with the wrong sha256", 120, () => ManagedRuntime.start()));
  assert.ok(!existsSync(installed), "a bundle with the wrong sha256 was installed");
  delete process.env.NANOSB_RUNTIME_SHA256;

  const rt = await limited("install and start", 120, () => ManagedRuntime.start());
  try {
    assert.equal(rt.proc.spawnfile, installed);
    const out = await limited("create and exec", CREATE_LIMIT, async () => {
      const client = await SandboxClient.connect(rt.socket);
      const box = await client.create({ image: IMAGE, name: "one", cpus: 1, memory_mb: 256, detached: true });
      return resultOf(await box.exec("echo", ["first"]));
    });
    assert.deepEqual(out, { exit_code: 0, stdout: "first\n", stderr: "" });
  } catch (err) {
    assert.fail(`${err.message}${boxLogs(["one"])}`);
  } finally {
    try {
      await limited("clean up", 60, () => cleanUp(rt.socket, "one"));
    } finally {
      await rt.close();
    }
  }
});
