import { afterEach, describe, expect, it, vi } from "vitest";
import { watchKeychainImport } from "../src/keychain-import";
import { clearIpc, stubIpc } from "./support/ipc";

afterEach(() => clearIpc());

describe("watchKeychainImport", () => {
  it("reports an import once, then its end", async () => {
    let left = 2;
    stubIpc({ secret_store_status: () => ({ importing: left-- > 0 }) });
    const seen: boolean[] = [];
    const stop = watchKeychainImport((importing) => seen.push(importing), 5);
    await vi.waitFor(() => expect(seen).toEqual([true, false]));
    stop();
  });

  it("says nothing when no import runs", async () => {
    let calls = 0;
    stubIpc({
      secret_store_status: () => {
        calls++;
        return { importing: false };
      }
    });
    const seen: boolean[] = [];
    const stop = watchKeychainImport((importing) => seen.push(importing), 5);
    await vi.waitFor(() => expect(calls).toBe(1));
    await new Promise((r) => setTimeout(r, 30));
    expect(seen).toEqual([]);
    expect(calls).toBe(1);
    stop();
  });

  it("stops saying importing when the status can't be read", async () => {
    let first = true;
    stubIpc({
      secret_store_status: () => {
        if (first) {
          first = false;
          return { importing: true };
        }
        throw new Error("gone");
      }
    });
    const seen: boolean[] = [];
    const stop = watchKeychainImport((importing) => seen.push(importing), 5);
    await vi.waitFor(() => expect(seen).toEqual([true, false]));
    stop();
  });
});
