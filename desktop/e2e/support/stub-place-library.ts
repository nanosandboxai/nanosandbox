// Test-only stub of the library of an add-on's place (see ipc-stub.ts).
import type { ApiError } from "../../src/ipc/bindings/ApiError";
import type { PlaceAnswer } from "../../src/ipc/bindings/PlaceAnswer";
import type { PlaceAsked } from "../../src/ipc/bindings/PlaceAsked";
import type { PlaceChange } from "../../src/ipc/bindings/PlaceChange";
import type { PlaceEntry } from "../../src/ipc/bindings/PlaceEntry";
import type { PlaceEntryForm } from "../../src/ipc/bindings/PlaceEntryForm";
import type { PlaceEntrySheet } from "../../src/ipc/bindings/PlaceEntrySheet";
import type { PlaceKind } from "../../src/ipc/bindings/PlaceKind";
import type { PlaceLibrary } from "../../src/ipc/bindings/PlaceLibrary";

declare global {
  interface Window {
    /** Every call about it, in order. */
    __NSB_LIBRARY_CALLS__?: { cmd: string; kind: PlaceKind; args: Record<string, unknown> }[];
    /** What the person did on the page: `done` for all, or an answer; waiting without it. */
    __NSB_LIBRARY_ANSWER__?: "done" | PlaceAnswer;
  }
}

const NONE: PlaceEntryForm = { name: null, description: null, instructions: null, text: null, transport: null, command: null, args: null, env: null, url: null, headers: null, variable: null, username: null, value: null, file: null };
const entry = (id: string, name: string, about: string, more: Partial<PlaceEntry> = {}): PlaceEntry => ({ id, revision: "1", name, about, variable: null, all: false, projects: [], sandboxes: 0, sign_in: null, ...more });

export class PlaceLibraryStub {
  private entries: Record<PlaceKind, PlaceEntry[]> = {
    skills: [entry("s1", "review-diffs", "Reviews a diff for bugs", { all: true, sandboxes: 2 }), entry("s2", "sql-style", "How we name tables", { projects: ["p-1", "p-9"] })],
    mcp: [entry("m1", "tickets", "https://mcp.example.test/", { projects: ["p-1"], sandboxes: 1, sign_in: "out" }), entry("m2", "files", "npx files-mcp")],
    variables: [],
    secrets: [entry("k1", "staging-key", "", { variable: "API_KEY" })],
    artifacts: [entry("f1", "plan.csv", "12 KB")],
    registries: [entry("r1", "ghcr.io", "acme-ci", { all: true })]
  };
  private readonly forms: Record<string, Partial<PlaceEntryForm>> = {
    s1: { description: "Reviews a diff for bugs", instructions: "Look twice." },
    m1: { description: "Our tickets", transport: "http", url: "https://mcp.example.test/", headers: [{ name: "Authorization", value: "Bearer ${TICKETS}" }] },
    k1: { variable: "API_KEY" },
    r1: { username: "acme-ci" }
  };
  private asked: { kind: PlaceKind; changes: PlaceChange[] } | null = null;

  act(cmd: string, args: Record<string, unknown>): unknown {
    const { kind } = args.of as PlaceLibrary;
    if (cmd !== "place_library_asked") (window.__NSB_LIBRARY_CALLS__ ??= []).push({ cmd, kind, args });
    switch (cmd) {
      case "place_library":
        return [...this.entries[kind]];
      case "place_library_entry": {
        const e = this.entries[kind].find((x) => x.id === args.id);
        if (!e) throw { code: "Conflict", message: "Acme Lab doesn't have this any more." } satisfies ApiError;
        return { revision: e.revision, entry: { ...NONE, name: e.name, ...this.forms[e.id] } } satisfies PlaceEntrySheet;
      }
      case "place_library_save": {
        const changes = args.changes as PlaceChange[];
        if (changes.some((c) => c.entry.name?.includes("taken"))) throw { code: "Conflict", message: "Another one has this name. Choose another name." } satisfies ApiError;
        this.asked = { kind, changes };
        return { id: "a1", notes: kind === "mcp" && changes.some((c) => c.from) ? ["github: its keys stay here. Add them there as secrets that set GITHUB_TOKEN."] : [] } satisfies PlaceAsked;
      }
      case "place_library_asked": {
        const said = window.__NSB_LIBRARY_ANSWER__;
        if (said === undefined || !this.asked) return { state: "waiting", results: [] } satisfies PlaceAnswer;
        delete window.__NSB_LIBRARY_ANSWER__;
        if (said !== "done") return said;
        const { changes } = this.asked;
        const list = this.entries[this.asked.kind];
        for (const c of changes) {
          const at = list.findIndex((e) => e.id === c.id);
          const next = entry(c.id, c.entry.name ?? `copy of ${c.from}`, c.entry.description ?? c.entry.username ?? c.entry.value ?? "", { variable: c.entry.variable, projects: c.project ? [c.project] : [] });
          if (at < 0) list.push(next);
          else list[at] = { ...list[at], ...(c.entry.name ? { name: c.entry.name } : {}), revision: "2" };
        }
        return { state: "answered", results: changes.map((c) => ({ id: c.id, state: "done" as const, why: null })) } satisfies PlaceAnswer;
      }
      // (As if the person signed in on the page at once.)
      case "place_library_sign_in":
      case "place_library_sign_out":
        this.entries[kind] = this.entries[kind].map((e) => (e.id === args.id ? { ...e, sign_in: cmd === "place_library_sign_in" ? "in" : "out" } : e));
        return null;
      case "place_library_delete": {
        const e = this.entries[kind].find((x) => x.id === args.id);
        if (e?.revision !== args.revision) throw { code: "Changed", message: "It was changed meanwhile." } satisfies ApiError;
        this.entries[kind] = this.entries[kind].filter((x) => x !== e);
        return null;
      }
      default:
        return null;
    }
  }
}
