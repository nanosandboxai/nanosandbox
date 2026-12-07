// Fails the build if the dev-only mock IPC (src/ipc/mock.ts) leaked into dist/.
import { readdirSync, readFileSync, statSync } from "node:fs";
import { join } from "node:path";

const MARKER = "nsb-dev-mock-ipc";
const root = new URL("../dist/", import.meta.url).pathname;

function files(dir) {
  return readdirSync(dir).flatMap((name) => {
    const path = join(dir, name);
    return statSync(path).isDirectory() ? files(path) : [path];
  });
}

const leaked = files(root).filter((f) => /\.(js|html|css|map)$/.test(f) && readFileSync(f, "utf8").includes(MARKER));
if (leaked.length > 0) {
  console.error(`assert-no-mock: the dev mock IPC is in the production build:\n  ${leaked.join("\n  ")}`);
  process.exit(1);
}
console.log("assert-no-mock: dist/ has no dev mock IPC");
