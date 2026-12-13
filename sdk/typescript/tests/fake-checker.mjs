// fake-checker.mjs — test stand-in for pipe-identity.ps1 (same line protocol).
//
//   node fake-checker.mjs <script-path> [mode]
//
// Checks the script file it was given holds the embedded checker, then
// prints host noise and "ready" (CRLF, as PowerShell's WriteLine does) and
// answers each pipe name: names ending in "deny" -> "deny <reason>", "crash"
// -> exit, "hang" -> no answer, anything else -> "ok". Modes: "die" exits
// before "ready" after writing to stderr; "slow" never prints "ready".
import { readFileSync } from "node:fs";
import { createInterface } from "node:readline";

import { PIPE_IDENTITY_PS1 } from "../nanosandbox/pipe-identity.mjs";

const [script, mode] = process.argv.slice(2);
if (readFileSync(script, "utf8") !== PIPE_IDENTITY_PS1) {
  process.stderr.write("script mismatch\n");
  process.exit(3);
}
if (mode === "die") {
  process.stderr.write("Add-Type : Cannot add type. Constrained language mode\n");
  process.exit(1);
}
if (mode !== "slow") process.stdout.write("WARNING: host noise\r\nready\r\n");
const rl = createInterface({ input: process.stdin });
rl.on("line", (line) => {
  const name = line.trim();
  if (name === "crash") process.exit(2);
  if (name === "hang") return;
  if (name.endsWith("deny")) process.stdout.write(`deny named pipe ${name} is served by another user (S-1-5-21-x)\r\n`);
  else process.stdout.write("VERBOSE: noise\r\nok\r\n");
});
rl.on("close", () => process.exit(0));
