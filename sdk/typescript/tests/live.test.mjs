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
import {
  Case, Helper, RUN, SKIP, cases, cleanUp, limited, missingFor, missingOps, tail, thenCleanUp,
} from "./live.mjs";

describe("live corpus", { skip: SKIP }, () => {
  let helper;

  before(async () => {
    helper = await Helper.start();
  });

  after(async () => {
    if (!helper) return;
    try {
      const left = await cleanUp(helper.socket, RUN);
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
      const folder = mkdtempSync(join(tmpdir(), `nsb-${RUN}-`));
      try {
        await thenCleanUp(
          async () => {
            const client = await limited("connect", 30, () => SandboxClient.connect(helper.socket));
            await new Case(client, name, RUN, folder).all();
          },
          () => cleanUp(helper.socket, RUN),
        );
      } catch (err) {
        assert.fail(`${name}: ${err.message}\n--- the helper\n${tail(helper.log)}`);
      } finally {
        rmSync(folder, { recursive: true, force: true, maxRetries: 5 });
      }
    });
  }
});
