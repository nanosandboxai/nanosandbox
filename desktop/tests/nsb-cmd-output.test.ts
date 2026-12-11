import { describe, expect, it, vi } from "vitest";

const { NsbCmdOutput, NsbCmdConfirm } = await import("../src/components/nsb-cmd-output");

type Lit = HTMLElement & { updateComplete: Promise<boolean> };

async function mount<T extends Lit>(tag: string, set: (el: T) => void): Promise<T> {
  const el = document.createElement(tag) as T;
  set(el);
  document.body.append(el);
  await el.updateComplete;
  return el;
}

const texts = (el: Element, sel: string) => [...(el.shadowRoot?.querySelectorAll(sel) ?? [])].map((n) => n.textContent?.trim());

describe("nsb-cmd-output", () => {
  it("renders_text_tables_and_details", async () => {
    const el = await mount<InstanceType<typeof NsbCmdOutput>>("nsb-cmd-output", (e) => {
      e.result = { kind: "text", text: "Apply failed", error: true };
    });
    expect(el.shadowRoot?.querySelector(".error pre")?.textContent).toBe("Apply failed");

    el.result = { kind: "table", title: "Mounts · claude", columns: ["Mode", "Host", "Guest"], rows: [["RW", "/c", "/home/developer"]], note: "Source repo: /p" };
    await el.updateComplete;
    expect(texts(el, "h4")).toEqual(["Mounts · claude"]);
    expect(texts(el, "th")).toEqual(["Mode", "Host", "Guest"]);
    expect(texts(el, "td")).toEqual(["RW", "/c", "/home/developer"]);
    expect(texts(el, ".note")).toEqual(["Source repo: /p"]);

    // An empty table shows its note only.
    el.result = { kind: "table", title: "Available agents", columns: ["Agent"], rows: [], note: "No agents in registry." };
    await el.updateComplete;
    expect(el.shadowRoot?.querySelector("table")).toBeNull();
    expect(texts(el, ".note")).toEqual(["No agents in registry."]);

    el.result = { kind: "details", title: "Agent: reviewer", fields: [{ key: "Skills", value: "tdd" }], body: null };
    await el.updateComplete;
    expect(texts(el, ".kv span")).toEqual(["Skills", "tdd"]);
    expect(el.shadowRoot?.querySelector(".body")).toBeNull();

    let dismissed = 0;
    el.addEventListener("nsb-dismiss", () => dismissed++);
    el.shadowRoot?.querySelector<HTMLButtonElement>('[aria-label="Dismiss"]')?.click();
    expect(dismissed).toBe(1);
    el.remove();
  });
});


/** The kit dialog inside an `nsb-cmd-confirm`. */
function kitDialog(el: Element): (HTMLElement & { open: boolean; heading: string; tone: string }) | null {
  return el.shadowRoot?.querySelector("nsb-dialog") ?? null;
}

describe("nsb-cmd-confirm", () => {
  it("lists_what_it_touches_and_answers_yes_or_no", async () => {
    const el = await mount<InstanceType<typeof NsbCmdConfirm>>("nsb-cmd-confirm", (e) => {
      e.confirm = {
        action: { kind: "Destroy", pane_ids: [1, 2] },
        title: "Destroy 2 agents?",
        body: "Each sandbox below is killed.",
        items: ["claude · sandbox a", "codex · sandbox b"],
        confirm: "Destroy"
      };
    });
    // The kit's danger dialog: title, body, the affected list, Cancel and the solid confirm.
    const dialog = kitDialog(el);
    expect([dialog?.open, dialog?.heading, dialog?.tone]).toEqual([true, "Destroy 2 agents?", "danger"]);
    expect(texts(el, "li")).toEqual(["claude · sandbox a", "codex · sandbox b"]);
    expect([...(dialog?.querySelectorAll("nsb-button") ?? [])].map((b) => b.textContent?.trim())).toEqual(["Cancel", "Destroy"]);
    const events: string[] = [];
    el.addEventListener("nsb-confirm", () => events.push("yes"));
    el.addEventListener("nsb-cancel", () => events.push("no"));
    const reopen = async () => {
      el.confirm = el.confirm ? { ...el.confirm } : null;
      await el.updateComplete;
      expect(kitDialog(el)?.open).toBe(true);
    };
    dialog?.querySelector<HTMLElement>('[data-close="confirm"]')?.click();
    await reopen();
    dialog?.querySelector<HTMLElement>('[data-close="cancel"]')?.click();
    await reopen();
    // Esc cancels, like the scrim.
    dialog?.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true, composed: true, cancelable: true }));
    await vi.waitFor(() => expect(events).toEqual(["yes", "no", "no"]));
    // Without a confirm it stays closed, still showing the last one while it fades.
    el.confirm = null;
    await el.updateComplete;
    expect(kitDialog(el)?.open).toBe(false);
    expect(kitDialog(el)?.heading).toBe("Destroy 2 agents?");
    expect(texts(el, "li")).toEqual(["claude · sandbox a", "codex · sandbox b"]);
    el.remove();
  });
});

// `/gc` only removes stopped sandboxes the desktop created: its confirm lists
// each sandbox and dir, and every output names the stopped sandboxes it
// leaves alone.
const { stubCommand, stubConfirm } = await import("../e2e/support/stub-commands");

describe("gc", () => {
  const OTHERS = /\d+ other stopped sandboxes not created by this app are left alone \(use `nanosb gc`\)\./;

  it("dry_run_names_the_sandboxes_it_leaves_alone", async () => {
    const out = stubCommand("/gc --dry-run", 1, "claude-a3f9c1");
    if (out.kind !== "Table") throw new Error(out.kind);
    const el = await mount<InstanceType<typeof NsbCmdOutput>>("nsb-cmd-output", (e) => {
      e.result = { kind: "table", title: out.title, columns: out.columns, rows: out.rows, note: out.note };
    });
    expect(texts(el, "th")).toEqual(["Sandbox", "Directory", "Size"]);
    expect(texts(el, "td")[0]).toBe("opencode-91aa4e");
    const note = el.shadowRoot?.querySelector(".note")?.textContent ?? "";
    expect(note).toMatch(OTHERS);
    expect(note).toContain("Nothing was removed.");
    el.remove();
  });

  it("real_run_confirms_every_sandbox_and_dir", async () => {
    const out = stubCommand("/gc", 1, "claude-a3f9c1");
    if (out.kind !== "Confirm") throw new Error(out.kind);
    expect(out.action).toEqual({ kind: "Gc", sandboxes: ["opencode-91aa4e"], pane_ids: [] });
    const el = await mount<InstanceType<typeof NsbCmdConfirm>>("nsb-cmd-confirm", (e) => {
      e.confirm = { action: out.action, title: out.title, body: out.body, items: out.items, confirm: out.confirm };
    });
    const dialog = kitDialog(el);
    expect(dialog?.heading).toBe("Remove 1 stopped sandbox?");
    expect(dialog?.textContent ?? "").toMatch(OTHERS);
    expect(texts(el, "li")).toEqual(["opencode-91aa4e · ~/.nanosandbox/sandboxes/opencode-91aa4e · 212.0 MiB"]);
    const events: string[] = [];
    el.addEventListener("nsb-confirm", () => events.push("yes"));
    el.addEventListener("nsb-cancel", () => events.push("no"));
    expect(dialog?.querySelector('[data-close="confirm"]')?.textContent?.trim()).toBe("Remove");
    dialog?.querySelector<HTMLElement>('[data-close="cancel"]')?.click();
    el.confirm = el.confirm ? { ...el.confirm } : null;
    await el.updateComplete;
    dialog?.querySelector<HTMLElement>('[data-close="confirm"]')?.click();
    await vi.waitFor(() => expect(events).toEqual(["no", "yes"]));
    el.remove();

    // The confirmed run reports one row per sandbox, plus the same line.
    const done = stubConfirm(out.action);
    if (done.kind !== "Table") throw new Error(done.kind);
    expect(done.rows).toEqual([["opencode-91aa4e", "~/.nanosandbox/sandboxes/opencode-91aa4e", "Removed."]]);
    expect(done.note).toMatch(OTHERS);
  });
});
