import type { AppBootstrap } from "../src/ipc/bindings/AppBootstrap";

const GIB = 1024 ** 3;

/** A connected, compatible bootstrap; override runtime fields per test. */
export function bootstrapFixture(overrides: Partial<AppBootstrap["runtime"]> = {}): AppBootstrap {
  return {
    version: "0.3.0",
    runtime: {
      helper_socket: "/home/u/.nanosandbox/helper.sock",
      runtime_version: "0.3.0",
      protocol_version: "1.0.0",
      capabilities: ["lifecycle", "exec_pty"],
      source: "Running",
      compatible: true,
      runtime_exe: "/usr/local/bin/nanosb-runtime",
      ...overrides
    },
    host: {
      cpu_count: 10,
      memory_total_bytes: 16 * GIB,
      memory_available_bytes: 8 * GIB,
      disk_free_bytes: null
    }
  };
}
