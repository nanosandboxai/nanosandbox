// The Overview page: what needs the user, what the agents do, the latest.
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import type { MetricsEvent } from "../src/ipc/bindings/MetricsEvent";
import type { SandboxRow } from "../src/ipc/bindings/SandboxRow";
import { active, inUse, needsLine, statesLine } from "../src/overview";
import { clearIpc, stubIpc } from "./support/ipc";

const { noticeStore } = await import("../src/notices");
await import("../src/components/nsb-overview");
type View = HTMLElementTagNameMap["nsb-overview"];

const box = (name: string, p: Partial<SandboxRow> = {}): SandboxRow => ({ name, image: "i", agent: null, model: null, state: "running", overdue: false, saving_bytes: null, ends_with_run: null, exit_code: null, ports: [], project_id: null, folders: [], project: null, branch: null, started_at_ms: null, labels: {}, ...p });
const use = (name: string, p: Partial<MetricsEvent> = {}): MetricsEvent => ({ name, cpu_pct: 12.4, cpus: 2, mem_bytes: 512 * 1024 ** 2, host_mem_bytes: 1024 ** 3, mem_total_bytes: 0, disk_bytes: 0, ...p });
const root = (el: Element) => el.shadowRoot as ShadowRoot;
const text = (n: Node | null | undefined) => (n?.textContent ?? "").replace(/\s+/g, " ").trim();
const card = (el: View, name: string) => root(el).querySelector(`section[aria-label="${name}"]`);

async function mount(props: Partial<View>): Promise<View> {
  const el = Object.assign(document.createElement("nsb-overview"), { capabilities: ["restart"], ...props });
  document.body.append(el);
  await el.updateComplete;
  return el;
}
function heard(el: HTMLElement, name: string): unknown[] {
  const got: unknown[] = [];
  el.addEventListener(name, (e) => got.push((e as CustomEvent).detail));
  return got;
}

beforeEach(() => noticeStore.reset());
afterEach(() => {
  document.body.innerHTML = "";
  clearIpc();
});

describe("overview", () => {
  it("orders_and_counts_the_ones_that_are_up", () => {
    const rows = [box("plain", { started_at_ms: 1 }), box("late", { agent: "claude", started_at_ms: 9 }), box("early", { agent: "codex", started_at_ms: 2 }), box("off", { state: "stopped" }), box("held", { state: "paused" }), box("new", { state: "starting" })];
    expect(active(rows).map((r) => r.name)).toEqual(["early", "late", "plain", "held", "new"]);
    expect(statesLine(active(rows))).toBe("3 running, 1 starting, 1 paused");
    expect(statesLine([])).toBe("none right now");
    expect(inUse(rows, { late: use("late"), plain: use("plain", { cpus: 1 }) })).toEqual({ cpus: 3, memory: 2 * 1024 ** 3 });
    expect([0, 1, 2].map(needsLine)).toEqual(["Nothing needs you right now", "1 thing needs you", "2 things need you"]);
  });

  it("lists_what_needs_the_user", async () => {
    const done: string[] = [];
    noticeStore.notify({ tone: "error", title: "Could not pull x", detail: "denied" });
    noticeStore.notify({ tone: "success", title: "Volume pgdata created", action: undefined });
    const calls: Record<string, unknown>[] = [];
    stubIpc({
      sandbox_action: (a) => {
        calls.push(a);
        return null;
      }
    });
    const el = await mount({ sandboxes: [box("web", { state: "error", exit_code: 3 }), box("api", { state: "stopping", overdue: true }), box("ok")] });
    expect(text(root(el).querySelector(".pagehead .sub"))).toBe("3 things need you");
    const lines = [...card(el, "Needs you")!.querySelectorAll(".ln .what")].map(text);
    expect(lines).toEqual(["web failedIt ended with exit code 3. Its logs may say more.", "api takes long to stopYou can wait, or kill it.", "Could not pull xdenied"]);
    expect(text(card(el, "Latest"))).toContain("Volume pgdata created");
    expect(text(card(el, "Latest"))).not.toContain("Could not pull");
    const shown = heard(el, "nsb-open-sandbox");
    root(el).querySelector<HTMLElement>('[label="Show api"]')!.click();
    expect(shown).toEqual(["api"]);
    root(el).querySelector<HTMLElement>('[label="Restart web"]')!.click();
    expect(calls).toMatchObject([{ name: "web", action: "restart" }]);
    root(el).querySelector<HTMLElement>('[label="Dismiss: Could not pull x"]')!.click();
    await el.updateComplete;
    expect(text(root(el).querySelector(".pagehead .sub"))).toBe("2 things need you");
    expect(done).toEqual([]);
  });

  it("a_restart_that_loses_files_is_asked_where_its_details_are", async () => {
    const el = await mount({ sandboxes: [box("old", { state: "error", ends_with_run: "Its files go with it" })] });
    const shown = heard(el, "nsb-open-sandbox");
    root(el).querySelector<HTMLElement>('[label="Restart old"]')!.click();
    expect(shown).toEqual(["old"]);
  });

  it("shows_what_the_agents_do_and_asks_for_their_use", async () => {
    const names: unknown[] = [];
    document.body.addEventListener("nsb-visible-names", (e) => names.push((e as CustomEvent).detail), { once: true });
    const el = await mount({ sandboxes: [box("claude-1", { agent: "claude", project: "/code/shop", branch: "nanosb/x", started_at_ms: Date.now() - 125_000 }), box("p", { state: "paused" })], metrics: { "claude-1": use("claude-1") } });
    const lines = [...card(el, "What your agents are doing")!.querySelectorAll(".ln")];
    expect(text(lines[0])).toBe("claude-1 shop · nanosb/x 12% CPU · 512 MBup 2m");
    expect(text(lines[1])).toContain("paused");
    expect(names).toEqual([["claude-1"]]);
    const opened = heard(el, "nsb-open-terminal");
    lines[0]!.querySelector<HTMLElement>("nsb-icon-button")!.click();
    expect(opened).toEqual([{ name: "claude-1" }]);
    const went = heard(el, "nsb-navigate");
    root(el).querySelectorAll<HTMLElement>(".total").forEach((t) => t.click());
    expect(went).toEqual(["sandboxes", "sandboxes", "projects"]);
  });

  it("says_that_all_is_quiet", async () => {
    const el = await mount({});
    expect(card(el, "Needs you")).toBeNull();
    expect(text(root(el))).toContain("Nothing is running. Start a sandbox and it appears here.");
    expect(text(root(el).querySelector(".pagehead .sub"))).toBe("Nothing needs you right now");
  });
});
