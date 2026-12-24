import { afterEach, describe, expect, it, vi } from "vitest";
import type { Settings } from "../src/ipc/bindings/Settings";
import type { StorageSummary } from "../src/ipc/bindings/StorageSummary";
import type { SettingsSnapshot } from "../src/ipc/bindings/SettingsSnapshot";
import { clearIpc, savedSettings, settingsView, stubIpc } from "./support/ipc";
import { bootstrapFixture } from "./fixtures";
import "../src/components/nsb-settings-terminal";
import "../src/components/nsb-settings-storage";
import type { NsbSettingsTerminal } from "../src/components/nsb-settings-terminal";
import type { NsbSettingsStorage } from "../src/components/nsb-settings-storage";
import { defaultSettings, loadSettings, resetSettingsForTests, settings, xtermOptions } from "../src/settings";
import { LEGACY_THEME_KEY, migrateLegacyTheme } from "../src/theme";
import { noticeStore } from "../src/notices";
import type { NsbDialog } from "@nanosandbox/ui/dialog";
import type { NsbRow } from "@nanosandbox/ui/row";
import type { NsbSegmented } from "@nanosandbox/ui/segmented";
import type { NsbSlider } from "@nanosandbox/ui/slider";
import type { NsbSwitch } from "@nanosandbox/ui/switch";
import type { NsbTextField } from "@nanosandbox/ui/text-field";

const GIB = 1024 ** 3;
const text = (n: Element | null | undefined) => (n?.textContent ?? "").replace(/\s+/g, " ").trim();
/** Fire a kit control's typed `change`, as the control does when the user settles a value. */
function change<T>(target: Element | null | undefined, detail: T): void {
  if (!target) throw new Error("no control");
  target.dispatchEvent(new CustomEvent<T>("change", { detail, bubbles: true, composed: true }));
}

/** settings_get / settings_set over a deep-merging fake. */
function settingsBackend(initial: Settings = defaultSettings()): { patches: unknown[]; value: () => Settings } {
  let value = initial;
  const patches: unknown[] = [];
  stubIpc({
    settings_get: () => settingsView(value),
    settings_set: (a) => {
      patches.push(a.patch);
      const p = a.patch as Partial<Record<keyof Settings, Record<string, unknown>>>;
      value = {
        ...value,
        terminal: { ...value.terminal, ...(p.terminal ?? {}) },
        appearance: { ...value.appearance, ...(p.appearance ?? {}) }
      } as Settings;
      return savedSettings(value);
    }
  });
  return { patches, value: () => value };
}

afterEach(() => {
  document.body.innerHTML = "";
  clearIpc();
  resetSettingsForTests();
  try {
    window.localStorage.removeItem(LEGACY_THEME_KEY);
  } catch (err) {
    console.warn(String(err));
  }
});

describe("terminal & appearance", () => {
  it("maps_settings_to_xterm_options", () => {
    expect(xtermOptions(defaultSettings().terminal)).toEqual({ fontSize: 12, scrollback: 5000, cursorStyle: "block", cursorBlink: true });
  });

  it("saves_theme_layout_font_scrollback_and_cursor", async () => {
    const b = settingsBackend();
    await loadSettings();
    const el = document.createElement("nsb-settings-terminal") as NsbSettingsTerminal;
    el.settings = settings();
    document.body.append(el);
    await el.updateComplete;
    const root = el.shadowRoot;
    // A click on the kit segmented control's radio.
    const pick = (group: string, label: string) =>
      [...(root?.querySelector(`nsb-segmented[label="${group}"]`)?.shadowRoot?.querySelectorAll<HTMLElement>('[role="radio"]') ?? [])]
        .find((x) => text(x) === label)
        ?.click();
    pick("Theme", "Light");
    expect(document.documentElement.dataset.theme).toBe("light");
    await vi.waitFor(() => expect(b.patches).toEqual([{ appearance: { theme: "light" } }]));
    pick("Default workspace layout", "Grid");
    await vi.waitFor(() => expect(b.patches[1]).toEqual({ appearance: { default_layout: "grid" } }));
    const font = root?.querySelector<NsbSlider>("nsb-slider#font-size");
    if (!font) throw new Error("no font size");
    expect([font.min, font.max, font.value, font.unit, font.label]).toEqual([10, 20, 12, " px", "Font size"]);
    change(font, { value: 16 });
    await vi.waitFor(() => expect(b.patches[2]).toEqual({ terminal: { font_size: 16 } }));
    const scroll = root?.querySelector<NsbTextField>("nsb-text-field#scrollback");
    if (!scroll) throw new Error("no scrollback");
    expect([scroll.type, scroll.value, scroll.kind]).toEqual(["number", "5000", "integer"]);
    // Out of range: the field says why and nothing is saved.
    scroll.value = "500";
    change(scroll, { value: "500" });
    await el.updateComplete;
    expect(scroll.validationMessage).toBe("Use a value from 1,000 to 100,000");
    expect(b.patches).toHaveLength(3);
    scroll.value = "20000";
    change(scroll, { value: "20000" });
    await vi.waitFor(() => expect(b.patches[3]).toEqual({ terminal: { scrollback: 20000 } }));
    pick("Cursor style", "Bar");
    await vi.waitFor(() => expect(b.patches[4]).toEqual({ terminal: { cursor_style: "bar" } }));
    const blink = root?.querySelector<NsbSwitch>('nsb-switch[label="Cursor blink"]');
    expect(blink?.checked).toBe(true);
    blink?.click();
    await vi.waitFor(() => expect(b.patches[5]).toEqual({ terminal: { cursor_blink: false } }));
    await vi.waitFor(() => expect(settings().terminal).toEqual({ font_size: 16, scrollback: 20000, cursor_style: "bar", cursor_blink: false }));
  });

  it("scrollback_stepper_stays_in_range", async () => {
    const b = settingsBackend({ ...defaultSettings(), terminal: { font_size: 12, scrollback: 1000, cursor_style: "block", cursor_blink: true } });
    await loadSettings();
    const el = document.createElement("nsb-settings-terminal") as NsbSettingsTerminal;
    el.settings = settings();
    document.body.append(el);
    await el.updateComplete;
    const scroll = el.shadowRoot?.querySelector<NsbTextField>("nsb-text-field#scrollback");
    if (!scroll) throw new Error("no scrollback");
    await scroll.updateComplete;
    // ↓ from 1,000 would be 0: the stepper stops at 1,000, nothing changes and nothing is wrong.
    scroll.shadowRoot?.querySelector("input")?.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowDown", bubbles: true, composed: true, cancelable: true }));
    await el.updateComplete;
    expect(b.patches).toEqual([]);
    expect([scroll.value, scroll.validationMessage]).toEqual(["1000", ""]);
    // ↑ steps by 1,000.
    scroll.shadowRoot?.querySelector("input")?.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowUp", bubbles: true, composed: true, cancelable: true }));
    await vi.waitFor(() => expect(b.patches).toEqual([{ terminal: { scrollback: 2000 } }]));
    expect(el.shadowRoot?.querySelector('[role="alert"]')).toBeNull();
    // Cursor style and blink are two rows, so the segmented control keeps the
    // card's one control width and the switch sits at the row's right end.
    const cursor = el.shadowRoot?.querySelector('nsb-row[label="Cursor"]');
    expect(cursor?.querySelectorAll("nsb-segmented")).toHaveLength(1);
    expect(cursor?.querySelector("nsb-switch")).toBeNull();
    expect(el.shadowRoot?.querySelector('nsb-row[label="Cursor blink"] nsb-switch')).not.toBeNull();
  });

  it("failed_saves_snap_controls_back_but_rejected_typing_stays", async () => {
    const patches: unknown[] = [];
    stubIpc({
      settings_get: () => settingsView(defaultSettings()),
      settings_set: (a) => {
        patches.push(a.patch);
        throw { code: "Conflict", message: "settings.json is read-only" };
      }
    });
    await loadSettings();
    const el = document.createElement("nsb-settings-terminal") as NsbSettingsTerminal;
    el.settings = settings();
    document.body.append(el);
    await el.updateComplete;
    const root = el.shadowRoot;
    const alert = () => text(root?.querySelector('[role="alert"]'));

    // Font size: the slider moved to 16, the save failed, it shows the saved 12 again.
    const font = root?.querySelector<NsbSlider>("nsb-slider#font-size");
    if (!font) throw new Error("no font size");
    font.value = 16;
    change(font, { value: 16 });
    await vi.waitFor(() => expect(patches).toHaveLength(1));
    // The failure is a notification, worded plainly.
    await vi.waitFor(() => expect(noticeStore.items[0]).toMatchObject({ tone: "error", title: "Could not save the setting", detail: "settings.json is read-only." }));
    expect(root?.querySelector('[role="alert"]')).toBeNull();
    await vi.waitFor(() => expect(font.value).toBe(12));

    // Scrollback: an IPC failure restores the saved value…
    const scroll = root?.querySelector<NsbTextField>("nsb-text-field#scrollback");
    if (!scroll) throw new Error("no scrollback");
    scroll.value = "20000";
    change(scroll, { value: "20000" });
    await vi.waitFor(() => expect(patches).toHaveLength(2));
    await vi.waitFor(() => expect(scroll.value).toBe("5000"));
    // …while a value the field rejects keeps the typed text next to its message.
    scroll.value = "500";
    change(scroll, { value: "500" });
    await el.updateComplete;
    expect(scroll.validationMessage).toBe("Use a value from 1,000 to 100,000");
    expect(alert()).toBe("");
    expect(scroll.value).toBe("500");
    expect(patches).toHaveLength(2);

    // Blink: the switch flipped itself; two failures with the same message leave it on (the saved state).
    const blink = root?.querySelector<NsbSwitch>('nsb-switch[label="Cursor blink"]');
    if (!blink) throw new Error("no blink");
    for (let i = 3; i <= 4; i++) {
      blink.click();
      await vi.waitFor(() => expect(patches).toHaveLength(i));
      await vi.waitFor(() => expect(blink.checked).toBe(true));
    }
    // Cursor style: the segmented control goes back to Block.
    const cursor = root?.querySelector<NsbSegmented>('nsb-segmented[label="Cursor style"]');
    [...(cursor?.shadowRoot?.querySelectorAll<HTMLElement>('[role="radio"]') ?? [])].find((x) => text(x) === "Bar")?.click();
    await vi.waitFor(() => expect(patches).toHaveLength(5));
    await vi.waitFor(() => expect(cursor?.value).toBe("block"));
    expect(settings().terminal).toEqual(defaultSettings().terminal);
  });

  it("moves_the_localstorage_theme_into_settings_once", async () => {
    window.localStorage.setItem(LEGACY_THEME_KEY, "system");
    const b = settingsBackend();
    await loadSettings();
    await migrateLegacyTheme();
    expect(b.patches).toEqual([{ appearance: { theme: "system", theme_migrated: true } }]);
    expect(window.localStorage.getItem(LEGACY_THEME_KEY)).toBeNull();
    expect(settings().appearance).toMatchObject({ theme: "system", theme_migrated: true });
    await migrateLegacyTheme();
    expect(b.patches).toHaveLength(1);
  });

  it("migration_without_an_old_value_keeps_the_saved_theme", async () => {
    const b = settingsBackend({ ...defaultSettings(), appearance: { theme: "light", default_layout: "tabs", theme_migrated: false } });
    await loadSettings();
    await migrateLegacyTheme();
    expect(b.patches).toEqual([{ appearance: { theme: "light", theme_migrated: true } }]);
  });
});

const SNAP: SettingsSnapshot = {
  app_version: "0.3.0",
  platform: "macos",
  runtime: bootstrapFixture({ capabilities: ["lifecycle", "images"] }).runtime,
  runtime_error: null,
  nanosb_home: "/Users/me/.nanosandbox",
  desktop_dir: "/Users/me/.nanosandbox/desktop",
  workspace_file: "",
  recent_file: "",
  settings_file: "",
  logs_dir: "/Users/me/.nanosandbox/sandboxes",
  license: "Apache-2.0",
  repository: "https://github.com/nanosandboxai/nanosandbox",
  docs: "https://nanosandboxai.github.io"
};

const USAGE: StorageSummary = {
  home: "/Users/me/.nanosandbox",
  categories: [
    { label: "images", bytes: 3 * GIB },
    { label: "sandboxes", bytes: 1 * GIB }
  ],
  total_bytes: 4 * GIB,
  disk_free_bytes: 200 * GIB
};

describe("runtime & storage", () => {
  it("shows_disk_usage_image_cache_and_runs_gc_with_its_confirm", async () => {
    const runs: string[] = [];
    const confirmed: unknown[] = [];
    stubIpc({
      storage_summary: () => USAGE,
      image_list: () => [{ size_bytes: 2 * GIB }, { size_bytes: 1 * GIB }],
      command_run: (a) => {
        runs.push(String(a.input));
        return a.input === "/gc --dry-run"
          ? { kind: "Table", title: "gc dry run", columns: ["Sandbox"], rows: [["codex-old"]], note: "Nothing was removed." }
          : { kind: "Confirm", action: { kind: "Gc", sandboxes: ["codex-old"], pane_ids: [] }, title: "Remove 1 stopped sandbox?", body: "Removes its state.", items: ["codex-old"], confirm: "Remove" };
      },
      command_confirm: (a) => {
        confirmed.push(a.action);
        return { kind: "Message", text: "gc: removed 1 stopped sandbox(es)" };
      }
    });
    const el = document.createElement("nsb-settings-storage") as NsbSettingsStorage;
    el.snap = SNAP;
    document.body.append(el);
    await vi.waitFor(() => expect(el.usage).not.toBeNull());
    await vi.waitFor(() => expect(el.imageBytes).toBe(3 * GIB));
    await el.updateComplete;
    const usage = el.shadowRoot?.querySelector('nsb-card[aria-label="Disk usage"]');
    expect(text(usage?.querySelector(".total"))).toBe("4.0 GB");
    expect(text(usage?.querySelector(".hint"))).toContain("200.0 GB free on this disk");
    expect([...(usage?.querySelectorAll(".legend span") ?? [])].map((s) => text(s))).toEqual(["Images 3.0 GB", "Sandboxes 1.0 GB"]);
    expect([...(usage?.querySelectorAll(".bar i") ?? [])].map((i) => (i as HTMLElement).style.width)).toEqual(["75%", "25%"]);
    const cache = usage?.querySelector<NsbRow>('nsb-row[data-setting="Image cache"]');
    expect([cache?.label, text(cache)]).toEqual(["Image cache", "3.0 GB"]);

    const button = (label: string) => [...(el.shadowRoot?.querySelectorAll<HTMLElement>("nsb-button") ?? [])].find((b) => text(b) === label);
    expect(button("Clean up")?.getAttribute("variant")).toBe("danger");
    button("Preview cleanup")?.click();
    await vi.waitFor(() => expect(el.gcResult?.kind).toBe("table"));
    expect(runs).toEqual(["/gc --dry-run"]);
    button("Clean up")?.click();
    await vi.waitFor(() => expect(el.gcConfirm?.title).toBe("Remove 1 stopped sandbox?"));
    expect(confirmed).toEqual([]);
    await el.updateComplete;
    const d = el.shadowRoot?.querySelector<NsbDialog>("nsb-dialog");
    if (!d) throw new Error("no dialog");
    expect([d.open, d.heading, d.tone]).toEqual([true, "Remove 1 stopped sandbox?", "danger"]);
    expect([...d.querySelectorAll('[slot="body"] li')].map((li) => text(li))).toEqual(["codex-old"]);
    const ok = d.querySelector<HTMLElement>('nsb-button[data-close="confirm"]');
    expect([text(ok), ok?.getAttribute("variant"), ok?.hasAttribute("solid")]).toEqual(["Remove", "danger", true]);
    ok?.click();
    await vi.waitFor(() => expect(confirmed).toEqual([{ kind: "Gc", sandboxes: ["codex-old"], pane_ids: [] }]));
    await vi.waitFor(() => expect(el.gcResult).toEqual({ kind: "text", text: "gc: removed 1 stopped sandbox(es)", error: false }));
  });

  it("image_cache_needs_the_capability", async () => {
    stubIpc({ storage_summary: () => USAGE });
    const el = document.createElement("nsb-settings-storage") as NsbSettingsStorage;
    el.snap = { ...SNAP, runtime: bootstrapFixture({ capabilities: ["lifecycle"] }).runtime };
    document.body.append(el);
    await vi.waitFor(() => expect(el.usage).not.toBeNull());
    await el.updateComplete;
    expect(text(el.shadowRoot?.querySelector('nsb-row[data-setting="Image cache"]'))).toContain("Needs the runtime's images capability");
  });
});
