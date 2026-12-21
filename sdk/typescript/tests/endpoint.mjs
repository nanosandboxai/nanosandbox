// endpoint.mjs — test support: serve an in-process `net.Server` at an
// endpoint path on every OS. macOS/Linux: a Unix socket at the path. Windows:
// the named pipe the path maps to (docs/protocol/protocol.md section 2.1),
// plus the empty endpoint file a server creates after its pipe. An in-process
// server passes the client's identity check: its process token user is ours.
import { rmSync, writeFileSync } from "node:fs";

import { windowsPipeName } from "../nanosandbox/winpipe.mjs";

export const IS_WINDOWS = process.platform === "win32";

/**
 * Listen on `path`; resolves once the endpoint is live. Returns `close()`,
 * which destroys every open connection (so no client pin or server socket
 * keeps the test process alive), stops the server and removes the endpoint
 * file.
 */
export async function listenEndpoint(server, path) {
  const sockets = new Set();
  server.on("connection", (conn) => {
    sockets.add(conn);
    conn.on("close", () => sockets.delete(conn));
  });
  await new Promise((resolve, reject) => {
    server.once("listening", resolve);
    server.once("error", reject);
    server.listen(IS_WINDOWS ? windowsPipeName(path) : path);
  });
  if (IS_WINDOWS) writeFileSync(path, "");
  return {
    connections: () => sockets.size,
    /** End every open connection, keeping the server listening. */
    dropAll() {
      for (const s of sockets) s.end();
    },
    close() {
      if (IS_WINDOWS) rmSync(path, { force: true });
      for (const s of sockets) s.destroy();
      server.close();
    },
  };
}
