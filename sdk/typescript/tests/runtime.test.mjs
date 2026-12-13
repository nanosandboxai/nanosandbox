// runtime.test.mjs — ManagedRuntime's OS decisions, Windows branch included.
// Every decision takes `windows`/`env`/`exists` so both branches run on every OS.
import { test } from "node:test";
import assert from "node:assert/strict";
import { mkdtempSync, readFileSync, readdirSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

import {
  EMBEDDED_PROVISIONER,
  ManagedRuntime,
  embeddedProvisioner,
  findOnPath,
  findProvisioner,
  findRuntimeBin,
  nanosbHome,
  provisionerCommand,
  provisionerEnv,
  provisionerFile,
  runtimeBinName,
  serveCommand,
} from "../nanosandbox/runtime.mjs";
import { ENSURE_RUNTIME_PS1 } from "../nanosandbox/ensure-runtime-ps1.mjs";
import { sdkVersion } from "../nanosandbox/version.mjs";

const HERE = dirname(fileURLToPath(import.meta.url));
const REPO = join(HERE, "..", "..", "..");
const lf = (s) => s.replaceAll("\r\n", "\n");
const PS = "C:\\Windows\\System32\\WindowsPowerShell\\v1.0\\powershell.exe";

test("embedded provisioners match scripts/sdk", () => {
  const sh = readFileSync(join(REPO, "scripts", "sdk", "ensure-runtime.sh"), "utf8");
  const ps1 = readFileSync(join(REPO, "scripts", "sdk", "ensure-runtime.ps1"), "utf8");
  assert.equal(lf(EMBEDDED_PROVISIONER), lf(sh));
  assert.equal(lf(ENSURE_RUNTIME_PS1), lf(ps1));
  assert.ok(/^[\x00-\x7f]*$/.test(ENSURE_RUNTIME_PS1), "Windows PowerShell reads BOM-less scripts as ANSI");
  assert.equal(embeddedProvisioner(true), ENSURE_RUNTIME_PS1);
  assert.equal(embeddedProvisioner(false), EMBEDDED_PROVISIONER);
});

test("helper binary and home on Windows", () => {
  assert.equal(runtimeBinName(true), "nanosb-runtime.exe");
  assert.equal(runtimeBinName(false), "nanosb-runtime");
  assert.equal(
    nanosbHome({ windows: true, env: { USERPROFILE: "C:\\Users\\alice" } }),
    "C:\\Users\\alice\\.nanosandbox",
  );
  assert.equal(nanosbHome({ windows: true, env: { NANOSB_HOME: "D:\\nb" } }), "D:\\nb");
});

test("findRuntimeBin order on Windows: env, NANOSB_HOME\\bin, PATH, repo target\\debug", () => {
  const env = {
    NANOSB_RUNTIME_BIN: "C:\\custom\\nanosb-runtime.exe",
    USERPROFILE: "C:\\Users\\alice",
    PATH: 'C:\\tools;"C:\\Program Files\\nb";C:\\other',
  };
  const all = new Set([
    "C:\\custom\\nanosb-runtime.exe",
    "C:\\Users\\alice\\.nanosandbox\\bin\\nanosb-runtime.exe",
    "C:\\Program Files\\nb\\nanosb-runtime.exe",
    "C:\\repo\\target\\debug\\nanosb-runtime.exe",
  ]);
  const opts = (have) => ({
    windows: true,
    env,
    repoRoot: "C:\\repo",
    exists: (p) => have.has(p),
    isExecutable: (p) => have.has(p),
  });
  const have = new Set(all);
  const order = [];
  for (;;) {
    const found = findRuntimeBin(opts(have));
    if (!found) break;
    order.push(found);
    have.delete(found);
  }
  assert.deepEqual(order, [...all]);
  assert.equal(
    findOnPath("nanosb-runtime.exe", { windows: true, env: { Path: "C:\\x;C:\\y" }, isExecutable: (p) => p === "C:\\y\\nanosb-runtime.exe" }),
    "C:\\y\\nanosb-runtime.exe",
  );
});

test("findRuntimeBin on macOS/Linux keeps the POSIX names", () => {
  const found = findRuntimeBin({
    windows: false,
    env: { PATH: "/opt/a:/opt/b" },
    repoRoot: "/repo",
    exists: () => false,
    isExecutable: (p) => p === "/opt/b/nanosb-runtime",
  });
  assert.equal(found, "/opt/b/nanosb-runtime");
});

test("provisioner on Windows: ensure-runtime.ps1 under Windows PowerShell", () => {
  assert.equal(provisionerFile(true), "ensure-runtime.ps1");
  assert.equal(provisionerFile(false), "ensure-runtime.sh");
  // The repo copy is found from the SDK directory.
  const repoScript = findProvisioner({ windows: true, env: {} });
  assert.equal(repoScript, join(REPO, "scripts", "sdk", "ensure-runtime.ps1"));
  assert.equal(
    findProvisioner({ windows: true, env: { NANOSB_PROVISIONER: "C:\\p.ps1" }, exists: (p) => p === "C:\\p.ps1" }),
    "C:\\p.ps1",
  );
  // No script anywhere: the embedded copy is used.
  assert.equal(findProvisioner({ windows: true, env: {}, exists: () => false }), null);
  const [exe, args] = provisionerCommand("C:\\t\\ensure-runtime.ps1", { windows: true, env: { SystemRoot: "C:\\Windows" } });
  assert.equal(exe, PS);
  assert.deepEqual(args, ["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-File", "C:\\t\\ensure-runtime.ps1"]);
  assert.deepEqual(provisionerCommand("/t/ensure-runtime.sh", { windows: false }), ["bash", ["/t/ensure-runtime.sh"]]);
});

test("provisioner env pins NANOSB_VERSION to the SDK version unless set", () => {
  assert.equal(provisionerEnv({}).NANOSB_VERSION, sdkVersion());
  assert.equal(provisionerEnv({ NANOSB_VERSION: "9.9.9" }).NANOSB_VERSION, "9.9.9");
  const pkg = JSON.parse(readFileSync(join(HERE, "..", "package.json"), "utf8"));
  assert.equal(sdkVersion(), pkg.version);
});

test("serve command", () => {
  assert.deepEqual(serveCommand("C:\\nb\\nanosb-runtime.exe", "C:\\t\\helper.sock"), [
    "C:\\nb\\nanosb-runtime.exe",
    ["serve", "--socket", "C:\\t\\helper.sock"],
  ]);
});

test("ManagedRuntime.start fails cleanly when the helper cannot run", async () => {
  const before = new Set(readdirSync(tmpdir()).filter((n) => n.startsWith("nanosb-e2e-")));
  const dir = mkdtempSync(join(tmpdir(), "nanosb-rt-"));
  try {
    await assert.rejects(
      ManagedRuntime.start(5000, { bin: join(dir, runtimeBinName()) }),
      /exited before opening its socket/,
    );
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
  const after = readdirSync(tmpdir()).filter((n) => n.startsWith("nanosb-e2e-") && !before.has(n));
  assert.deepEqual(after, [], "the private temp dir is removed");
});
