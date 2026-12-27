// Unit tests of live.mjs, the support of the live tests: no helper, no sandbox.

import { test } from "node:test";
import assert from "node:assert/strict";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

import { cases, ofRun, stepsOf, thenCleanUp } from "./live.mjs";

const fail = (message) => async () => {
  throw new Error(message);
};
const pass = async () => {};

test("a failure and a failed clean-up are both reported", async () => {
  await assert.rejects(thenCleanUp(fail("the real one"), fail("the other")), {
    message: "the real one\n--- the clean-up failed: the other",
  });
  let cleaned = false;
  await assert.rejects(
    thenCleanUp(fail("the real one"), async () => {
      cleaned = true;
    }),
    { message: "the real one" },
  );
  assert.ok(cleaned);
  await assert.rejects(thenCleanUp(pass, fail("the other")), { message: "the clean-up failed: the other" });
  await thenCleanUp(pass, pass);
});

test("only the exact run id is ours", () => {
  const names = ["go1", "go1-a", "go1x", "go10-a", "ago1", "go"];
  assert.deepEqual(names.filter((name) => ofRun(name, "go1")), ["go1", "go1-a"]);
});

test("a corpus that checks nothing is refused", (t) => {
  const folder = mkdtempSync(join(tmpdir(), "nsb-support-"));
  t.after(() => rmSync(folder, { recursive: true }));
  const write = (steps) => writeFileSync(join(folder, "x.json"), JSON.stringify({ steps }));
  assert.throws(() => cases(folder), /no cases in/);
  write([]);
  assert.throws(() => stepsOf("x", folder), /x has no steps/);
  write([{ op: "state", start: "s", expect: "running" }]);
  assert.throws(() => stepsOf("x", folder), /s expects something and is never joined/);
});
