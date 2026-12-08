// Test-only IPC stub for Vitest: answers the app's real `invoke` calls
// (src/ipc/client.ts → `window.__TAURI_INTERNALS__`) from per-test handlers.
// The app has no mock of its own; tests that do not need the bridge keep
// stubbing `../src/ipc/client` with `vi.mock` instead.
import { clearMocks, mockIPC } from "@tauri-apps/api/mocks";
import type { ApiError } from "../../src/ipc/bindings/ApiError";

/** One answer per IPC command; the value (or a returned promise) is what `invoke` resolves to. */
export type IpcHandlers = Record<string, (args: Record<string, unknown>) => unknown>;

/** Every command the stub was asked, in order. */
export const ipcCalls: string[] = [];

/** Answer IPC with `handlers`; an unknown command rejects with `Unsupported`. */
export function stubIpc(handlers: IpcHandlers): void {
  ipcCalls.length = 0;
  mockIPC((cmd, args) => {
    ipcCalls.push(cmd);
    const handler = handlers[cmd];
    if (!handler) throw { code: "Unsupported", message: `${cmd} is not stubbed` } satisfies ApiError;
    return handler((args ?? {}) as Record<string, unknown>);
  });
}

/** Remove the stub (call from `afterEach`). */
export function clearIpc(): void {
  clearMocks();
  ipcCalls.length = 0;
}
