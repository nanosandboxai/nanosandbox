// The New sandbox sheet's part for a place of the add-on.
import { afterEach, describe, expect, it, vi } from "vitest";
import type { AddOnForm } from "../src/ipc/bindings/AddOnForm";
import type { AddOnWanted } from "../src/ipc/bindings/AddOnWanted";
import { PlaceForm, newRequest, staysText } from "../src/place-form";
import { clearIpc, stubIpc } from "./support/ipc";

const answer = (size: string): AddOnForm => ({ fields: [{ id: "size", label: "Size", help: null, kind: "choice", choices: [], value: size, problem: null }], notes: [], problem: null, repositories: [], only_here: [], most: 1, cost: null, copies: false, variables: false, gets: [], volumes: null, extras_problem: {}, links: [], stays: [] });
const wanted = { place: "lab", agent: "claude", project: null, place_project: null, repositories: [], home_volume: null };
const settled = (f: PlaceForm) => vi.waitFor(() => expect(f.asking).toBe(false));

afterEach(clearIpc);

describe("PlaceForm", () => {
  it("shows_only_the_answer_for_what_is_wanted_now", async () => {
    const waiting: ((f: AddOnForm) => void)[] = [];
    stubIpc({ addon_form: () => new Promise<AddOnForm>((r) => waiting.push(r)) });
    const form = new PlaceForm(() => {});
    form.follow(wanted);
    await vi.waitFor(() => expect(waiting).toHaveLength(1));
    form.follow({ ...wanted, agent: "codex" });
    await vi.waitFor(() => expect(waiting).toHaveLength(2));
    waiting[1](answer("new"));
    await settled(form);
    waiting[0](answer("old"));
    await Promise.resolve();
    expect(form.value("size")).toBe("new");
    // Another place starts anew; this computer asks nothing.
    form.follow(null);
    expect([form.form, form.asking, form.value("size")]).toEqual([null, false, undefined]);
  });

  it("extra_volumes_go_along_and_the_new_id_comes_back", async () => {
    const asked: AddOnWanted[] = [];
    let made: AddOnWanted | null = null;
    stubIpc({
      addon_form: (args: unknown) => {
        asked.push((args as { wanted: AddOnWanted }).wanted);
        return { ...answer("s"), volumes: [{ value: "data", label: "data", held: null }], extras_problem: { data: "No path" }, links: [{ item: "money", label: "Add money" }] };
      },
      addon_create: (args: unknown) => {
        made = (args as { wanted: AddOnWanted }).wanted;
        return "a1";
      }
    }, { events: true });
    const form = new PlaceForm(() => {});
    expect([form.volumes, form.extrasProblem, form.links]).toEqual([null, {}, []]);
    form.follow(wanted);
    await settled(form);
    expect(asked[0].extras).toEqual([]);
    const extras = [{ name: "data", path: "/data", readonly: false }];
    form.follow({ ...wanted, extras });
    await settled(form);
    expect(asked[1].extras).toEqual(extras);
    expect([form.volumes?.length, form.extrasProblem, form.links.length]).toEqual([1, { data: "No path" }, 1]);
    expect(await form.create("Lab")).toBe("a1");
    expect(made).toMatchObject({ extras });
  });

  it("a_launch_names_the_branch_that_was_shown", async () => {
    const web = { address: "https://github.com/acme/web", access: "private" as const, branches: ["main", "next"], base: "main", problem: null };
    const gone = { address: "https://github.com/acme/gone", access: "none" as const, branches: [], base: null, problem: "Not found." };
    const asked: AddOnWanted[] = [];
    let made: AddOnWanted | null = null;
    stubIpc({
      addon_form: (args: unknown) => {
        asked.push((args as { wanted: AddOnWanted }).wanted);
        return { ...answer("s"), repositories: [web, gone] };
      },
      addon_create: (args: unknown) => {
        made = (args as { wanted: AddOnWanted }).wanted;
        return null;
      }
    }, { events: true });
    const form = new PlaceForm(() => {});
    expect([form.repositories, form.most]).toEqual([{}, 1]);
    form.follow({ ...wanted, repositories: [{ address: web.address, ticked: true, branch: null }, { address: gone.address, ticked: false, branch: null }] });
    await settled(form);
    expect(form.repositories[web.address]).toEqual({ access: "private", branches: ["main", "next"], base: "main", problem: null });
    expect(form.repositories[gone.address].access).toBe("none");
    // Only once: the next change asks as usual.
    form.again();
    await settled(form);
    form.set("size", "m");
    await settled(form);
    expect(asked.map((w) => w.again)).toEqual([false, true, false]);
    await form.create("Acme Lab");
    expect(made!.repositories).toEqual([{ address: web.address, ticked: true, branch: "main" }]);
  });

  it("what_it_gets_is_asked_with_only_what_was_changed", async () => {
    const asked: AddOnWanted["picks"][] = [];
    const entry = (id: string, on: boolean) => ({ id, name: id, about: null, secret: false, given: null, on, slot: null });
    stubIpc({
      addon_form: (args: unknown) => {
        const { picks } = (args as { wanted: AddOnWanted }).wanted;
        asked.push(picks);
        const entries = [entry("a", picks.a ?? true), entry("b", picks.b ?? false), entry("c", picks.c ?? true)];
        return { ...answer("s"), gets: [{ kind: "skills", off: null, entries }, { kind: "mcp", off: "Not here", entries: [] }] };
      }
    });
    const form = new PlaceForm(() => {});
    form.follow({ ...wanted, project: "p" });
    await settled(form);
    expect(form.gets().map((g) => [g.kind, g.can.choose, g.off])).toEqual([["skills", true, undefined], ["mcp", false, "Not here"]]);
    form.pick({ do: "use", kind: "skills", ids: ["a", "b"] });
    await settled(form);
    form.pick({ do: "leave", kind: "skills", id: "a" });
    await settled(form);
    expect(form.gets()[0].entries.map((e) => e.on)).toEqual([false, true, false]);
    form.follow({ ...wanted, project: "q" });
    await settled(form);
    expect(asked).toEqual([{}, { b: true, c: false }, { a: false, b: true, c: false }, {}]);
  });

  it("only_a_create_has_the_variables_and_another_agent_no_model_of_the_last", async () => {
    const calls: string[] = [];
    const model = { id: "model", label: "Model", help: null, kind: "text" as const, choices: [], value: "opus", problem: null };
    stubIpc({
      addon_form: (args: unknown) => {
        calls.push(JSON.stringify(args));
        return { ...answer("s"), fields: [...answer("s").fields, model], variables: true };
      },
      addon_create: (args: unknown) => {
        calls.push(JSON.stringify(args));
        return null;
      }
    }, { events: true });
    const form = new PlaceForm(() => {});
    expect(form.takesVariables).toBe(false);
    form.follow({ ...wanted, agent: "claude" });
    await settled(form);
    expect(form.takesVariables).toBe(true);
    form.set("size", "m");
    await settled(form);
    form.follow({ ...wanted, agent: "codex" });
    await settled(form);
    expect(calls.map((c) => c.includes("opus"))).toEqual([false, true, false]);
    await form.create("Acme Lab", { TOKEN: "x" });
    expect(calls.map((c) => c.includes("TOKEN"))).toEqual([false, false, false, true]);
  });

  it("asks_again_with_the_same_request_only_after_silence", async () => {
    const requests: string[] = [];
    let fails: { code: string; message: string } | null = { code: "NoAnswer", message: "silent" };
    stubIpc({
      addon_form: () => answer("s"),
      addon_create: (args: unknown) => {
        requests.push((args as { request: string }).request);
        if (fails) throw fails;
        return null;
      }
    }, { events: true });
    const sheet = async () => {
      const form = new PlaceForm(() => {});
      form.follow(wanted);
      await settled(form);
      return form;
    };
    const refused = { code: "Conflict", message: "Too many." };
    await expect((await sheet()).create("Acme Lab")).rejects.toMatchObject({ message: expect.stringContaining("may or may not be in Acme Lab") });
    // Another sheet, a refusal of the second try, and then success: still the first request.
    fails = refused;
    await expect((await sheet()).create("Acme Lab")).rejects.toMatchObject({ message: "Too many." });
    fails = null;
    await (await sheet()).create("Acme Lab");
    // Done: the next is another one, and a plain refusal ends its request.
    fails = refused;
    await expect((await sheet()).create("Acme Lab")).rejects.toMatchObject({ message: "Too many." });
    fails = null;
    await (await sheet()).create("Acme Lab");
    expect(new Set(requests.slice(0, 3)).size).toBe(1);
    expect(new Set(requests).size).toBe(3);
  });

  it("remembers_a_silent_try_that_another_sheets_refusal_ended", async () => {
    const tries: { request: string; end: (e: { code: string; message: string } | null) => void }[] = [];
    stubIpc({
      addon_form: () => answer("s"),
      addon_create: (args: unknown) =>
        new Promise((done, fail) => tries.push({ request: (args as { request: string }).request, end: (e) => (e ? fail(e) : done(null)) }))
    }, { events: true });
    const press = async () => {
      const form = new PlaceForm(() => {});
      form.follow({ ...wanted, agent: "goose" });
      await settled(form);
      const n = tries.length;
      const end = form.create("Acme Lab").catch(() => {});
      await vi.waitFor(() => expect(tries).toHaveLength(n + 1));
      return end;
    };
    const press1 = press();
    await vi.waitFor(() => expect(tries).toHaveLength(1));
    const press2 = press();
    await vi.waitFor(() => expect(tries).toHaveLength(2));
    tries[1].end({ code: "Conflict", message: "No." });
    await press2;
    tries[0].end({ code: "NoAnswer", message: "Lost." });
    await press1;
    const press3 = press();
    await vi.waitFor(() => expect(tries).toHaveLength(3));
    tries[2].end(null);
    await press3;
    expect(new Set(tries.map((t) => t.request)).size).toBe(1);
  });

  it("ends_a_request_that_is_over_even_after_silence", async () => {
    const requests: string[] = [];
    const ends = ["NoAnswer", "RequestOver", null];
    stubIpc({
      addon_form: () => answer("s"),
      addon_create: (args: unknown) => {
        requests.push((args as { request: string }).request);
        const code = ends[requests.length - 1];
        if (code) throw { code, message: "Gone." };
        return null;
      }
    }, { events: true });
    const form = new PlaceForm(() => {});
    form.follow({ ...wanted, agent: "opencode" });
    await settled(form);
    await expect(form.create("Acme Lab")).rejects.toMatchObject({ message: expect.stringMatching(/^Gone\. The sandbox may/) });
    await expect(form.create("Acme Lab")).rejects.toMatchObject({ message: "Gone." });
    await form.create("Acme Lab");
    expect(requests[1]).toBe(requests[0]);
    expect(requests[2]).not.toBe(requests[0]);
  });

  it("words", () => {
    expect(staysText([])).toBeNull();
    expect(staysText(["a", "b"])).toBe("Only on this computer, so not in the new sandbox: a and b.");
    expect(newRequest()).not.toBe(newRequest());
  });
});
