import { describe, expect, it } from "vitest";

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
    const dialog = el.shadowRoot?.querySelector('[role="alertdialog"]');
    expect(dialog?.querySelector("h3")?.textContent).toBe("Destroy 2 agents?");
    expect(texts(el, "li")).toEqual(["claude · sandbox a", "codex · sandbox b"]);
    const events: string[] = [];
    el.addEventListener("nsb-confirm", () => events.push("yes"));
    el.addEventListener("nsb-cancel", () => events.push("no"));
    el.shadowRoot?.querySelector<HTMLButtonElement>(".btn.danger")?.click();
    el.shadowRoot?.querySelector<HTMLButtonElement>(".btn:not(.danger)")?.click();
    el.shadowRoot?.querySelector<HTMLElement>(".scrim")?.click();
    expect(events).toEqual(["yes", "no", "no"]);
    expect(el.shadowRoot?.querySelector<HTMLButtonElement>(".btn.danger")?.textContent).toBe("Destroy");
    el.remove();
  });
});
