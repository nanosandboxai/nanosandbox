import { describe, expect, it, vi } from "vitest";
import type { SettingsSnapshot } from "../src/ipc/bindings/SettingsSnapshot";
import { bootstrapFixture } from "./fixtures";

const ipc = vi.hoisted(() => ({
  snap: null as SettingsSnapshot | null,
  revealed: [] as string[],
  revealError: null as unknown,
  opened: [] as string[]
}));

vi.mock("@tauri-apps/plugin-opener", () => ({
  openUrl: async (url: string) => {
    ipc.opened.push(url);
  }
}));

vi.mock("../src/ipc/client", async (importOriginal) => {
  const real = await importOriginal<typeof import("../src/ipc/client")>();
  return {
    ...real,
    settingsSnapshot: async () => {
      if (!ipc.snap) throw { code: "RuntimeUnavailable", message: "no helper" };
      return ipc.snap;
    },
    settingsReveal: async (which: string) => {
      ipc.revealed.push(which);
      if (ipc.revealError) throw ipc.revealError;
    }
  };
});

const { NsbSettings, SOURCE_LABEL, pathRows } = await import("../src/components/nsb-settings");
const { keymap } = await import("../src/keymap");

type El = InstanceType<typeof NsbSettings>;

const SNAP: SettingsSnapshot = {
  app_version: "0.3.0",
  platform: "macos",
  runtime: bootstrapFixture({ capabilities: ["lifecycle", "secrets"], source: "SpawnedBundled" }).runtime,
  runtime_error: null,
  nanosb_home: "/Users/me/.nanosandbox",
  desktop_dir: "/Users/me/.nanosandbox/desktop",
  workspace_file: "/Users/me/.nanosandbox/desktop/workspace.json",
  recent_file: "/Users/me/.nanosandbox/desktop/recent.json",
  logs_dir: "/Users/me/.nanosandbox/sandboxes",
  license: "Apache-2.0",
  repository: "https://github.com/nanosandboxai/nanosandbox",
  docs: "https://nanosandboxai.github.io"
};

async function mount(): Promise<El> {
  const el = document.createElement("nsb-settings") as El;
  document.body.append(el);
  await vi.waitFor(() => expect(el.snap !== null || el.error !== null).toBe(true));
  await el.updateComplete;
  return el;
}

const section = (el: El, name: string) => el.shadowRoot?.querySelector<HTMLElement>(`section[aria-label="${name}"]`);
const text = (node: Element | null | undefined) => (node?.textContent ?? "").replace(/\s+/g, " ").trim();
/** A section's `.kv` pairs and notes, one space between cells. */
const cells = (node: Element | null | undefined) =>
  [...(node?.querySelectorAll(".kv > span, .cap, .hint, .notice") ?? [])].map((c) => text(c)).join(" ");

describe("nsb-settings", () => {
  it("shows_runtime_paths_keyboard_and_about", async () => {
    ipc.snap = SNAP;
    const el = await mount();
    const rt = cells(section(el, "Runtime"));
    expect(rt).toContain("Runtime 0.3.0");
    expect(rt).toContain("Protocol 1.0.0");
    expect(rt).toContain(`Source ${SOURCE_LABEL.SpawnedBundled}`);
    expect(rt).toContain("/home/u/.nanosandbox/helper.sock");
    expect(rt).toContain("/usr/local/bin/nanosb-runtime");
    expect(rt).toContain("lifecycle secrets");
    expect(rt).toContain("never restarts or stops it");
    // No restart: the helper is shared.
    expect(rt.toLowerCase()).not.toContain("restart helper");
    expect(section(el, "Runtime")?.querySelector("button")).toBeNull();

    expect(pathRows(SNAP).map((r) => [r.label, r.reveal])).toEqual([
      ["NANOSB_HOME", "NanosbHome"],
      ["Desktop data", "DesktopData"],
      ["Sandbox logs", "Logs"]
    ]);
    expect(text(section(el, "Paths"))).toContain("workspace.json, recent.json");

    const keys = [...(section(el, "Keyboard")?.querySelectorAll("tr") ?? [])].map((r) => r.querySelector("td")?.textContent);
    expect(keys).toEqual(keymap().map((k) => k.keys));

    const about = cells(section(el, "About"));
    const logo = section(el, "About")?.querySelector<HTMLImageElement>("img.logo");
    expect(logo?.getAttribute("src")).toMatch(/logo\.svg$|^data:image\/svg\+xml/);
    expect(logo?.alt).toBe("Nanosandbox");
    expect(about).toContain("Version 0.3.0");
    expect(about).toContain("Licence Apache-2.0");
    section(el, "About")?.querySelector("a")?.click();
    await vi.waitFor(() => expect(ipc.opened).toEqual(["https://github.com/nanosandboxai/nanosandbox"]));
    el.remove();
  });

  it("reveals_and_copies_paths", async () => {
    ipc.snap = SNAP;
    ipc.revealed = [];
    const el = await mount();
    el.shadowRoot?.querySelector<HTMLButtonElement>('button[aria-label="Reveal Sandbox logs"]')?.click();
    await vi.waitFor(() => expect(ipc.revealed).toEqual(["Logs"]));
    ipc.revealError = { code: "NotFound", message: "/Users/me/.nanosandbox/sandboxes does not exist yet" };
    el.shadowRoot?.querySelector<HTMLButtonElement>('button[aria-label="Reveal Desktop data"]')?.click();
    await vi.waitFor(() => expect(text(el.shadowRoot?.querySelector('[role="status"]'))).toContain("does not exist yet"));
    ipc.revealError = null;
    const writes: string[] = [];
    Object.defineProperty(navigator, "clipboard", { value: { writeText: async (t: string) => void writes.push(t) }, configurable: true });
    el.shadowRoot?.querySelector<HTMLButtonElement>('button[aria-label="Copy NANOSB_HOME path"]')?.click();
    await vi.waitFor(() => expect(writes).toEqual(["/Users/me/.nanosandbox"]));
    el.remove();
  });

  it("switches_the_theme", async () => {
    ipc.snap = SNAP;
    const el = await mount();
    const seg = [...(section(el, "Appearance")?.querySelectorAll<HTMLButtonElement>(".seg button") ?? [])];
    expect(seg.map((b) => b.textContent?.trim())).toEqual(["Dark", "Light", "System"]);
    seg[1]?.click();
    await el.updateComplete;
    expect(document.documentElement.dataset.theme).toBe("light");
    expect(seg[1]?.getAttribute("aria-pressed")).toBe("true");
    seg[0]?.click();
    expect(document.documentElement.dataset.theme).toBe("dark");
    el.remove();
  });

  it("warns_when_the_runtime_is_older_than_the_app", async () => {
    ipc.snap = { ...SNAP, runtime: { ...SNAP.runtime!, runtime_version: "0.3.0", app_version: "0.3.1", outdated: true } };
    const el = await mount();
    expect(cells(section(el, "Runtime"))).toContain("Runtime 0.3.0 is older than this app (0.3.1)");
    el.remove();
    ipc.snap = SNAP;
  });

  it("shows_why_there_is_no_runtime", async () => {
    ipc.snap = { ...SNAP, runtime: null, runtime_error: { code: "RuntimeUnavailable", message: "no helper on helper.sock" } };
    const el = await mount();
    expect(cells(section(el, "Runtime"))).toContain("No runtime: no helper on helper.sock");
    ipc.snap = null;
    const failed = await mount();
    expect(text(failed.shadowRoot?.querySelector('[role="alert"]'))).toBe("no helper");
    el.remove();
    failed.remove();
  });
});
