// The add-on for the Playwright suites. Without `__NSB_ADDON__` there is
// none, as in a plain install of the app.
import { emit } from "@tauri-apps/api/event";
import type { AddOnGetsEntry } from "../../src/ipc/bindings/AddOnGetsEntry";
import type { PlaceChange } from "../../src/ipc/bindings/PlaceChange";
import type { PlaceKind } from "../../src/ipc/bindings/PlaceKind";
import type { AddOnNotice } from "../../src/ipc/bindings/AddOnNotice";
import type { AddOnTerminalEvent } from "../../src/ipc/bindings/AddOnTerminalEvent";
import type { AddOnLook } from "../../src/ipc/bindings/AddOnLook";
import type { AddOnPrWanted } from "../../src/ipc/bindings/AddOnPrWanted";
import type { AddOnSeen } from "../../src/ipc/bindings/AddOnSeen";
import type { AddOnTerminalOf } from "../../src/ipc/bindings/AddOnTerminalOf";
import type { AddOnView } from "../../src/ipc/bindings/AddOnView";
import type { AddOnForm } from "../../src/ipc/bindings/AddOnForm";
import type { AddOnWanted } from "../../src/ipc/bindings/AddOnWanted";
import type { PlaceIdentity } from "../../src/ipc/bindings/PlaceIdentity";
import { ADDON_EVENT, ADDON_NOTICE_EVENT, ADDON_PROGRESS_EVENT } from "../../src/ipc/client";

declare global {
  interface Window {
    /** What the add-on shows first. */
    __NSB_ADDON__?: AddOnView;
    /** The add-on shows something else. */
    __NSB_ADDON_SHOW__?: (view: AddOnView | null) => void;
    __NSB_ADDON_NOTIFY__?: (notice: AddOnNotice) => void;
    /** The items chosen, in order. */
    __NSB_ADDON_CHOSEN__?: string[];
    /** What was asked of the places' sandboxes ("lab/a1 stop"), in order. */
    __NSB_ADDON_ACTS__?: string[];
    /** What was looked at in the places' sandboxes, in order. */
    __NSB_ADDON_LOOKS__?: AddOnLook[];
    /** The form offers times, and one that is typed. */
    __NSB_ADDON_TIMES__?: boolean;
    /** What a look at a pull request says, and those that were asked for. */
    __NSB_ADDON_PR__?: { problem?: string | null; made?: boolean; uncommitted?: number; by_hand?: boolean };
    __NSB_ADDON_PRS__?: AddOnPrWanted[];
    /** What was wanted of a place's form and of each create, in order. */
    /** The form asks for an address, in the Project group. */
    __NSB_ADDON_MOST__?: number;
    /** The id of what the next create makes. */
    __NSB_ADDON_MADE__?: string;
    __NSB_ADDON_FORMS__?: AddOnWanted[];
    __NSB_ADDON_CREATES__?: { wanted: AddOnWanted; request: string; variables: Record<string, string> }[];
    /** A create waits for this (its answer: a refusal, or null). */
    __NSB_ADDON_ANSWER__?: (refusal: string | null) => void;
    __NSB_ADDON_PROGRESS__?: (text: string) => void;
    /** What was asked of the terminals, in order ("open lab/a1", "in ls", "close"). */
    __NSB_ADDON_TERMINAL__?: string[];
    /** The size the terminal was opened with. */
    __NSB_ADDON_TERMINAL_SIZE__?: { cols: number; rows: number };
    /** The open terminal says this. */
    __NSB_ADDON_SAYS__?: (event: AddOnTerminalEvent) => void;
    /** The add-on's refusal of the next one. */
    __NSB_ADDON_REFUSES__?: string | null;
    /** The identities of the places. */
    __NSB_IDENTITIES__?: PlaceIdentity[];
  }
}

/** Offered times and one that is typed, which is 5 minutes to 2 hours. */
function times({ values }: AddOnWanted): AddOnForm["fields"] {
  const text = { help: null, kind: "text" as const, choices: [], problem: null };
  const time = values.time ?? "3600";
  const [hours, minutes] = [String(values.hours ?? "1"), String(values.minutes ?? "0")];
  const own = Number(hours) * 60 + Number(minutes);
  return [
    { ...text, id: "time", label: "Lands after", kind: "choice", choices: [{ value: "3600", label: "1 h" }, { value: "own", label: "Own time" }], value: time },
    ...(time === "own" ? [{ ...text, id: "hours", label: "Hours", value: hours }, { ...text, id: "minutes", label: "Minutes", value: minutes, problem: own >= 5 && own <= 120 ? null : "Type 5 minutes to 2 h." }] : [])
  ];
}

const said = (what: AddOnTerminalOf): string => (what.is === "agent" ? "" : what.is === "shell" ? " shell" : ` ${what.id ?? "new"}`);

function seen(look: AddOnLook): AddOnSeen {
  switch (look.do) {
    case "pull_request": {
      const { problem, made, uncommitted, by_hand } = { problem: null, made: false, uncommitted: 2, by_hand: false, ...window.__NSB_ADDON_PR__ };
      const none = { is: "pull_request" as const, problem: null, give: null, plan: null, name: "", email: "" };
      if (problem) return { ...none, problem, give: { item: "login-0", label: "Give login" } };
      const before = made ? { branch: "lab/one", number: by_hand ? null : 7, page: "https://git.example.test/acme/shop/pull/7" } : null;
      return { ...none, name: "Dana", email: "dana@example.test", plan: { repository: "git.example.test/acme/shop", into: "main", account: "dana", branch: "lab/one", before, by_hand, commits: made ? [] : ["Add a <b>cart</b>", "Fix the total"], more: false, uncommitted } };
    }
    case "logs":
      return { is: "logs", text: "the lab started\n" };
    case "folder":
      if (look.path === "shop") return { is: "folder", entries: [{ name: "README.md", kind: "file", size: 6, link: false }], more: false };
      return { is: "folder", entries: [{ name: "a.log", kind: "file", size: 2048, link: false }, { name: "shop", kind: "folder", size: null, link: false }], more: false };
    case "file":
      return look.path === "a.log" ? { is: "file", size: 2048, text: null, too_long: false } : { is: "file", size: 6, text: "# Shop", too_long: false };
    case "changes":
      return { is: "changes", repositories: [{ path: "shop", branch: "lab/one", more: false, pull_request: window.__NSB_ADDON_PR__?.made ? { number: 7, url: "https://git.example.test/acme/shop/pull/7" } : null, files: [{ path: "src/cart.ts", added: 2, removed: 1, status: "changed" }] }] };
    case "diff":
      return { is: "diff", text: "--- a/src/cart.ts\n+++ b/src/cart.ts\n@@ -1 +1,2 @@\n-old <b>line</b>\n+new line\n+more\n", binary: false, more: false };
    case "sessions":
      return { is: "sessions", supported: true, can_delete: true, sessions: [{ id: "s1", title: "Fix the cart", updated_ms: Date.now() - 300_000, messages: 4 }] };
    case "outputs":
      return { is: "outputs", files: [{ path: "report.md", size: 6, updated_ms: Date.now() }] };
    case "artifacts":
      return { is: "artifacts", files: [{ path: ".uploads/brief.pdf", size: 2048, updated_ms: Date.now() }] };
    case "gets":
      return {
        is: "gets",
        entries: [
          { id: "k1", kind: "skill", name: "review", about: "Reviews a change", state: null, secret: false },
          { id: "m1", kind: "mcp", name: "github", about: null, state: "Restart to load it", secret: false },
          { id: "v1", kind: "variable", name: "API_KEY", about: null, state: null, secret: true }
        ]
      };
    case "usage":
      return { is: "usage", cpus: 1, of_cpus: 2, memory: 1024 ** 3, of_memory: 4 * 1024 ** 3 };
  }
}

/** What was added to the place's library from the app, as its form has it then. */
function made(kind: PlaceKind, wanted: AddOnWanted): AddOnGetsEntry[] {
  const changes = (window.__NSB_LIBRARY_CALLS__ ?? []).filter((c) => c.cmd === "place_library_save" && c.kind === kind).flatMap((c) => c.args.changes as PlaceChange[]);
  return changes.map((c) => ({ id: c.id, name: c.entry.name ?? "", about: c.entry.variable, secret: kind === "secrets", given: null, on: wanted.picks[c.id] ?? false, slot: c.entry.variable, held: null }));
}

export class AddOnStub {
  constructor() {
    window.__NSB_ADDON_SHOW__ = (view) => void emit(ADDON_EVENT, view);
    window.__NSB_ADDON_NOTIFY__ = (notice) => void emit(ADDON_NOTICE_EVENT, notice);
  }

  handle(cmd: string, args: Record<string, unknown>): unknown {
    switch (cmd) {
      case "addon_view":
        return window.__NSB_ADDON__ ?? null;
      case "addon_choose":
        (window.__NSB_ADDON_CHOSEN__ ??= []).push(String(args.item));
        return null;
      case "addon_act": {
        (window.__NSB_ADDON_ACTS__ ??= []).push(`${String(args.place)}/${String(args.sandbox)} ${String(args.act)}`);
        const message = window.__NSB_ADDON_REFUSES__;
        window.__NSB_ADDON_REFUSES__ = null;
        if (message) throw { code: "Internal", message };
        return null;
      }
      case "place_identities":
        return window.__NSB_IDENTITIES__ ?? [];
      case "place_identity_page":
        (window.__NSB_ADDON_ACTS__ ??= []).push(`${String(args.place)} identities`);
        return null;
      case "place_identity_off": {
        const message = window.__NSB_ADDON_REFUSES__;
        window.__NSB_ADDON_REFUSES__ = null;
        if (message) throw { code: "Conflict", message };
        window.__NSB_IDENTITIES__ = window.__NSB_IDENTITIES__?.map((i) => (i.id === args.id ? { ...i, on: false } : i));
        return null;
      }
      case "addon_forget":
        (window.__NSB_ADDON_ACTS__ ??= []).push(`${String(args.place)}/${String(args.sandbox)} forget ${String(args.session)}`);
        return null;
      case "addon_look": {
        const look = args.look as AddOnLook;
        (window.__NSB_ADDON_LOOKS__ ??= []).push(look);
        return seen(look);
      }
      case "addon_pull_request": {
        (window.__NSB_ADDON_PRS__ ??= []).push(args.wanted as AddOnPrWanted);
        const message = window.__NSB_ADDON_REFUSES__;
        window.__NSB_ADDON_REFUSES__ = null;
        if (message) throw { code: "Conflict", message };
        window.__NSB_ADDON_PR__ = { ...window.__NSB_ADDON_PR__, made: true };
        return { branch: (args.wanted as AddOnPrWanted).branch, number: 7, page: "https://git.example.test/acme/shop/pull/7" };
      }
      case "addon_form": {
        const wanted = args.wanted as AddOnWanted;
        (window.__NSB_ADDON_FORMS__ ??= []).push(wanted);
        const size = wanted.values.size ?? "s";
        return {
          fields: [
            { id: "name", label: "Name", help: null, kind: "text", choices: [], value: wanted.values.name ?? "", problem: wanted.values.name === "My Shop" ? "Small letters, digits and dashes, at most 63" : null },
            { id: "size", label: "Size", help: "€0.05 an hour", link: { item: "sizes", label: "How it works" }, kind: "choice", choices: [{ value: "s", label: "Small" }, { value: "l", label: "Large" }, { value: "xl", label: "Huge", disabled: true }], value: size, problem: null },
            ...(window.__NSB_ADDON_TIMES__ ? times(wanted) : []),
            { id: "branch", label: "New branch", help: null, kind: "text", choices: [], value: wanted.values.branch ?? "lab/one", problem: null },
            ...(size === "l" ? [{ id: "keep", label: "Keep it running", help: "Until you stop it", kind: "switch" as const, choices: [], value: wanted.values.keep ?? false, problem: null }, { id: "task", label: "Task", help: "Optional", kind: "lines" as const, choices: [], value: wanted.values.task ?? "", problem: null }] : [])
          ],
          notes: ["It costs money until it ends."],
          problem: wanted.agent === "goose" ? "Goose isn't available in Acme Lab." : null,
          only_here: wanted.repositories.map((r) => r.address).filter((a) => a.startsWith("/")),
          repositories: wanted.repositories.filter((r) => !r.address.startsWith("/")).map(({ address }) => (address.includes("private") ? { address, access: "none" as const, branches: [], base: null, problem: "Not found or no access.", give: { item: "login-0", label: "Give login" } } : { address, access: "public" as const, branches: ["main", "next"], base: "main", problem: null, give: null })),
          most: window.__NSB_ADDON_MOST__ ?? 1,
          cost: "€0.05 an hour, at most €0.05",
          copies: wanted.values.branch === "copy",
          variables: true,
          gets: [
            { kind: "skills", off: null, entries: [{ id: "review", name: "review", about: "Reviews a change", secret: false, given: "Given to all projects", on: wanted.picks.review ?? true, slot: null, held: null }, { id: "deploy", name: "deploy", about: null, secret: false, given: null, on: wanted.picks.deploy ?? false, slot: null, held: null }, ...made("skills", wanted)] },
            { kind: "variables", off: null, entries: [...made("variables", wanted), ...made("secrets", wanted)] },
            { kind: "artifacts", off: null, entries: made("artifacts", wanted) },
            { kind: "mcp", off: "Choose servers on its page.", entries: [] }
          ],
          volumes: [{ value: "data", label: "data", held: null }, { value: "docs", label: "docs (used by the device Studio)", held: "It is in use by the device Studio, so this agent can only read it, as last saved." }],
          extras_problem: Object.fromEntries(wanted.extras.filter((e) => !e.path.startsWith("/")).map((e) => [e.name, "Type a full path such as /data."])),
          links: [],
          stays: ["1 commit that isn't pushed"]
        } satisfies AddOnForm;
      }
      case "addon_create": {
        const request = String(args.request);
        (window.__NSB_ADDON_CREATES__ ??= []).push({ wanted: args.wanted as AddOnWanted, request, variables: args.variables as Record<string, string> });
        window.__NSB_ADDON_PROGRESS__ = (text) => void emit(ADDON_PROGRESS_EVENT, [request, text]);
        return new Promise<string | null>((done, fail) => {
          window.__NSB_ADDON_ANSWER__ = (refusal) => (refusal === null ? done(window.__NSB_ADDON_MADE__ ?? null) : fail({ code: "Conflict", message: refusal }));
        });
      }
      case "addon_terminal_open": {
        (window.__NSB_ADDON_TERMINAL__ ??= []).push(`open ${String(args.place)}/${String(args.sandbox)}${said(args.what as AddOnTerminalOf)}`);
        window.__NSB_ADDON_TERMINAL_SIZE__ = args.size as { cols: number; rows: number };
        const channel = args.onEvent as { onmessage: (event: AddOnTerminalEvent) => void };
        window.__NSB_ADDON_SAYS__ = (event) => channel.onmessage(event);
        return window.__NSB_ADDON_TERMINAL__.length;
      }
      case "addon_terminal_input":
        window.__NSB_ADDON_TERMINAL__?.push(`in ${atob(String(args.b64))}`);
        return true;
      case "addon_terminal_close":
        window.__NSB_ADDON_TERMINAL__?.push("close");
        return null;
      case "addon_terminal_resize":
      case "addon_terminal_drawn":
        return true;
      case "addon_trial":
        return false;
      case "addon_focus":
        return null;
      default:
        return undefined;
    }
  }
}
