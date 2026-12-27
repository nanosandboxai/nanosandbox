import { readdirSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { describe, expect, it } from "vitest";

const root = join(__dirname, "..");
const permissions = (
  JSON.parse(readFileSync(join(root, "src-tauri/capabilities/default.json"), "utf8")) as { permissions: unknown[] }
).permissions;

describe("capabilities/default.json", () => {
  // The rest is not even in the app (`removeUnusedCommands`).
  it("grants the parts of the Tauri API that the UI imports, and no other", () => {
    const used = new Set<string>();
    for (const file of readdirSync(join(root, "src"), { recursive: true, encoding: "utf8" })) {
      if (!file.endsWith(".ts")) continue;
      const text = readFileSync(join(root, "src", file), "utf8");
      for (const [, part] of text.matchAll(/@tauri-apps\/api\/([a-z]+)/g)) used.add(part!);
    }
    // `core` is `invoke` and `Channel`: no permission of its own.
    used.delete("core");
    const granted = permissions.filter((p) => typeof p === "string" && /^core:.*default$/.test(p));
    expect(granted).toEqual([...used].sort().map((part) => `core:${part}:default`));
  });
});
