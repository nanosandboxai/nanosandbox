// docker.mjs — create a microVM with Docker enabled, wait for dockerd, and run
// `docker run hello-world` inside it.
//
//   node sdk/typescript/examples/docker.mjs [socket]
//
// Endpoint: the first argument, else NANOSB_SOCKET, else a helper started
// with ManagedRuntime. Image: NANOSB_DOCKER_IMAGE (default
// ghcr.io/nanosandboxai/nanosandbox/claude-docker:5f7d67a). Exits 2 when the
// helper does not advertise the "docker" capability.
import { ManagedRuntime, SandboxClient } from "../nanosandbox/index.mjs";

const LANG = "ts";
const DOCKERD_TIMEOUT_S = 180;
const DOCKERD_POLL_S = 3;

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

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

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

/** Run `docker info` every 3 s until it exits 0, for up to 180 s. */
async function waitForDockerd(box) {
  const start = Date.now();
  const deadline = start + DOCKERD_TIMEOUT_S * 1000;
  while (true) {
    const out = await box.exec("docker", ["info"]);
    if (out.exit_code === 0) {
      return Math.round((Date.now() - start) / 1000);
    }
    if (Date.now() + DOCKERD_POLL_S * 1000 > deadline) {
      throw new Error(
        `dockerd not ready after ${DOCKERD_TIMEOUT_S} s (last docker info exit=${out.exit_code}: ${String(out.stderr ?? "").trim()})`,
      );
    }
    await sleep(DOCKERD_POLL_S * 1000);
  }
}

async function main() {
  const { client, runtime } = await openEndpoint();
  const name = `example-docker-${LANG}-${process.pid}`;
  const image =
    process.env.NANOSB_DOCKER_IMAGE || "ghcr.io/nanosandboxai/nanosandbox/claude-docker:5f7d67a";
  try {
    console.log(`protocol: ${client.protocolVersion()}`);
    console.log(`capabilities: ${client.capabilities().join(",")}`);
    if (!client.supports("docker")) {
      console.log("docker capability not advertised by this helper");
      process.exitCode = 2;
      return;
    }

    try {
      const box = await client.create({
        image,
        name,
        cpus: 2,
        memory_mb: 3072,
        user: "developer",
        home: "/home/developer",
        detached: true,
        docker: { enabled: true, data_size_bytes: 4294967296 },
      });
      console.log(`created ${name} (${await box.state()})`);

      const secs = await waitForDockerd(box);
      console.log(`dockerd ready after ${secs} s`);

      const out = await box.exec("docker", ["run", "--rm", "--network", "host", "hello-world"]);
      console.log(`docker run exit=${out.exit_code}`);
      printLines(out.stdout);
      if (out.exit_code !== 0) throw new Error(`docker run failed: ${out.stderr}`);
      if (!String(out.stdout).includes("Hello from Docker!")) {
        throw new Error('docker run output lacks "Hello from Docker!"');
      }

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
  if (process.exitCode === undefined) console.log("OK");
}

main().catch((err) => {
  console.error(`error: ${err?.message ?? err}`);
  process.exitCode = 1;
});
