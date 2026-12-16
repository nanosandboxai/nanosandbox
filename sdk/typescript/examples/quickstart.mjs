// quickstart.mjs — create a microVM, run a command, use the filesystem and
// logs, then stop and remove it.
//
//   node sdk/typescript/examples/quickstart.mjs [socket]
//
// Endpoint: the first argument, else NANOSB_SOCKET, else a helper started
// with ManagedRuntime (provisioned on first use). Image: NANOSB_EXAMPLE_IMAGE
// (default docker.io/library/alpine:latest). Runs unchanged on macOS, Linux
// and Windows (on Windows the socket path names a named pipe).
import { ManagedRuntime, SandboxClient } from "../nanosandbox/index.mjs";

const LANG = "ts";

/** Connect to the given endpoint, or start a ManagedRuntime. */
async function openEndpoint() {
  const path = process.argv[2] || process.env.NANOSB_SOCKET;
  if (path) {
    console.log(`mode: connect ${path}`);
    return { client: await SandboxClient.connect(path), runtime: null };
  }
  const runtime = await ManagedRuntime.start();
  try {
    console.log(`mode: managed ${runtime.socket}`);
    return { client: await SandboxClient.connect(runtime.socket), runtime };
  } catch (err) {
    await runtime.close();
    throw err;
  }
}

function printLines(text) {
  for (const line of String(text ?? "").split(/\r?\n/)) {
    if (line !== "") console.log(`  | ${line}`);
  }
}

/** Remove the sandbox if it still exists (best effort). */
async function cleanup(client, name) {
  try {
    await client.get(name);
  } catch (err) {
    if (err?.code === "not_found") return;
  }
  try {
    await client.sandbox(name).remove(true);
  } catch (err) {
    console.error(`cleanup: remove ${name}: ${err.message}`);
  }
}

async function main() {
  const { client, runtime } = await openEndpoint();
  const name = `example-${LANG}-${process.pid}`;
  const image = process.env.NANOSB_EXAMPLE_IMAGE || "docker.io/library/alpine:latest";
  try {
    console.log(`protocol: ${client.protocolVersion()}`);
    console.log(`capabilities: ${client.capabilities().join(",")}`);

    try {
      const box = await client.create({
        image,
        name,
        cpus: 1,
        memory_mb: 512,
        detached: true,
      });
      console.log(`created ${name} (${await box.state()})`);

      const out = await box.exec("sh", ["-c", `echo hello from ${LANG} SDK; uname -sm`]);
      console.log(`exec exit=${out.exit_code}`);
      printLines(out.stdout);
      if (out.exit_code !== 0) throw new Error(`exec failed: ${out.stderr}`);

      const content = `written by the ${LANG} SDK\n`;
      await box.fsWrite("/tmp/example.txt", Buffer.from(content));
      const readBack = await box.fsReadToString("/tmp/example.txt");
      console.log(`fs read: ${readBack.trim()}`);
      if (readBack !== content) {
        throw new Error(`fs read mismatch: ${JSON.stringify(readBack)} != ${JSON.stringify(content)}`);
      }

      const lines = (await box.logs(5)) ?? [];
      console.log(`logs: ${lines.length} lines`);
      for (const line of lines) console.log(`  | ${String(line.data ?? "").trimEnd()}`);

      await box.stop();
      console.log("stopped");
      await box.remove(true);
      console.log("removed");
    } finally {
      await cleanup(client, name);
    }
  } finally {
    if (runtime) await runtime.close();
  }
  console.log("OK");
}

main().catch((err) => {
  console.error(`error: ${err?.message ?? err}`);
  process.exitCode = 1;
});
