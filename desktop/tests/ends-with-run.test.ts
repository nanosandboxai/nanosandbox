// What a confirm says of the files that end with a run (SandboxRow.ends_with_run).
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { SandboxRow } from "../src/ipc/bindings/SandboxRow";

const ipc = vi.hoisted(() => ({ rows: [] as unknown[], fail: false }));
vi.mock("../src/ipc/client", async (importOriginal) => ({
  ...(await importOriginal<typeof import("../src/ipc/client")>()),
  sandboxesList: async () => {
    if (ipc.fail) throw { code: "RuntimeUnavailable", message: "down" };
    return { revision: 1, rows: ipc.rows };
  }
}));

const { endsWith, restartConfirm, restartEnds } = await import("../src/sandboxes");
const { usersEnds } = await import("../src/store-restart");
const { copyCommand, NsbEndsNote } = await import("../src/components/nsb-ends-note");
const { noticeStore } = await import("../src/notices");

const COPY = "cp -Rp /home/me/.nanosandbox/bundles/6f1c/rootfs web-files";
const ENDS = `An older nanosb runs 'web', and all its files outside mounted folders end with that run. While it runs, \`${COPY}\` copies its whole disk into the current folder.`;
const row = (name: string, ends: string | null) => ({ name, state: "running", ends_with_run: ends }) as SandboxRow;

describe("files that end with a run", () => {
  beforeEach(() => noticeStore.clear());

  it("are_said_of_each_sandbox_that_has_some", () => {
    expect(endsWith(row("a", null), undefined, null, row("web", ENDS), {})).toEqual([ENDS]);
    expect([restartEnds([]), restartEnds([ENDS]).includes("if it can't start again"), restartEnds([ENDS, ENDS]).includes("if one can't start again")]).toEqual(["", true, true]);
  });

  it("make_a_restart_ask", async () => {
    const run = vi.fn(async () => undefined);
    expect(restartConfirm("a", row("a", null), run)).toBeNull();
    const ask = restartConfirm("web", row("web", ENDS), run);
    expect(ask).toMatchObject({ title: "Restart web?", label: "Restart", ends: [ENDS] });
    // It keeps them, unless it fails: never said as if they were lost.
    expect(ask?.body).toBe("The sandbox stops and starts again. It goes on with its files, but if it can't start again, its run ends, and files with it.");
    // A snapshot alone still asks, without a note.
    expect(restartConfirm("a", { state: "held", ends_with_run: null }, run)?.ends).toEqual([]);
  });

  it("are_those_of_the_sandboxes_a_delete_restarts", async () => {
    ipc.rows = [row("web", ENDS), row("other", "not asked about"), row("new", null)];
    expect(await usersEnds(["web", "new"])).toEqual([ENDS]);
    ipc.fail = true;
    expect(await usersEnds(["web"])).toEqual([]);
    ipc.fail = false;
  });

  it("have_a_note_whose_command_can_be_copied", async () => {
    expect([copyCommand(ENDS), copyCommand("Nothing to copy, see `nanosb ps`.")]).toEqual([COPY, null]);
    const writes: string[] = [];
    Object.defineProperty(navigator, "clipboard", { configurable: true, value: { writeText: async (t: string) => void writes.push(t) } });
    const el = new NsbEndsNote();
    el.ends = [ENDS, "No folder was found."];
    document.body.append(el);
    await el.updateComplete;
    const notes = [...el.shadowRoot!.querySelectorAll(".end")];
    expect(notes).toHaveLength(2);
    expect(notes[0].querySelector("span")?.textContent).toBe(ENDS.replaceAll("`", ""));
    expect(notes[0].querySelector("code")?.textContent).toBe(COPY);
    expect(notes[1].querySelector("nsb-button")).toBeNull();
    notes[0].querySelector<HTMLElement>("nsb-button")!.click();
    await vi.waitFor(() => expect(writes).toEqual([COPY]));
    await vi.waitFor(() => expect(noticeStore.items[0]?.title).toBe("Command copied"));
    el.remove();
  });
});
