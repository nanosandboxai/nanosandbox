// The shared live corpus, one test for each case (see live.mjs).
//
//   NANOSB_E2E=1 node --test sdk/typescript/tests/live.test.mjs
//   NANOSB_E2E=1 node --test --test-name-pattern=attach sdk/typescript/tests/live.test.mjs

import { after, before, describe, test } from "node:test";
import assert from "node:assert/strict";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

import { SandboxClient } from "../nanosandbox/index.mjs";
import { Case, Helper, SKIP, cases, cleanUp, limited, missingFor, missingOps, tail } from "./live.mjs";

describe("live corpus", { skip: SKIP }, () => {
  const run = `ts${process.pid}`;
  let helper;

  before(async () => {
    helper = await Helper.start();
  });

  after(async () => {
    if (!helper) return;
    try {
      const left = await limited("clean up", 60, () => cleanUp(helper.socket, run));
      assert.deepEqual(left, [], "sandboxes left behind");
    } finally {
      await helper.close();
    }
  });

  test("only what is listed is missing", () => {
    assert.deepEqual([...new Set(cases().flatMap(missingFor))].sort(), missingOps());
  });

  for (const name of cases()) {
    const missing = missingFor(name);
    if (missing.length) {
      console.error(`MISSING ${name}: this SDK has no ${missing.join(", ")}`);
      continue;
    }
    test(name, async () => {
      const folder = mkdtempSync(join(tmpdir(), "nsb-live-"));
      try {
        const client = await limited("connect", 30, () => SandboxClient.connect(helper.socket));
        await new Case(client, name, run, folder).all();
      } catch (err) {
        assert.fail(`${name}: ${err.message}\n--- the helper\n${tail(helper.log)}`);
      } finally {
        rmSync(folder, { recursive: true, force: true, maxRetries: 5 });
        await limited("clean up", 60, () => cleanUp(helper.socket, run));
      }
    });
  }
});
