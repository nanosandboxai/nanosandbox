// Fails the build if the test-only IPC stub (e2e/support/ipc-stub.ts, which
// carries MARKER) ever reaches dist/. The app has no mock of its own; this
// guards against one being reintroduced.
import { readdirSync, readFileSync, statSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

const MARKER = "nsb-dev-mock-ipc";
// fileURLToPath, not .pathname: on Windows that is "/C:/…", which fs reads as "C:\C:\…".
const root = fileURLToPath(new URL("../dist/", import.meta.url));

function files(dir) {
  return readdirSync(dir).flatMap((name) => {
    const path = join(dir, name);
    return statSync(path).isDirectory() ? files(path) : [path];
  });
}

const leaked = files(root).filter((f) => /\.(js|html|css|map)$/.test(f) && readFileSync(f, "utf8").includes(MARKER));
if (leaked.length > 0) {
  console.error(`assert-no-mock: the test-only IPC stub is in the production build:\n  ${leaked.join("\n  ")}`);
  process.exit(1);
}
console.log("assert-no-mock: dist/ has no IPC stub");
