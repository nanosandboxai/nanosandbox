// Test-only stub data for the Settings page, the toolbar's
// project menu and window controls, file pickers and upload progress (see
// ipc-stub.ts).
import { STUB_ENV_FILE } from "./stub-settings";
import type { Channel } from "@tauri-apps/api/core";
import { emit } from "@tauri-apps/api/event";
import type { ApiError } from "../../src/ipc/bindings/ApiError";
import type { AppBootstrap } from "../../src/ipc/bindings/AppBootstrap";
import type { CopiedProject } from "../../src/ipc/bindings/CopiedProject";
import type { ProjectFolder } from "../../src/ipc/bindings/ProjectFolder";
import type { AddOnGets } from "../../src/ipc/bindings/AddOnGets";
import type { AddOnGetsEntry } from "../../src/ipc/bindings/AddOnGetsEntry";
import type { AddOnField } from "../../src/ipc/bindings/AddOnField";
import type { AddOnProject } from "../../src/ipc/bindings/AddOnProject";
import type { PlaceProjectSheet } from "../../src/ipc/bindings/PlaceProjectSheet";
import type { PlaceImage } from "../../src/ipc/bindings/PlaceImage";
import type { PlaceProjectForm } from "../../src/ipc/bindings/PlaceProjectForm";
import type { PlaceHome } from "../../src/ipc/bindings/PlaceHome";
import type { ProjectLeft } from "../../src/ipc/bindings/ProjectLeft";
import type { ProjectForm } from "../../src/ipc/bindings/ProjectForm";
import type { CopyProgress } from "../../src/ipc/bindings/CopyProgress";
import type { ProjectEntry } from "../../src/ipc/bindings/ProjectEntry";
import type { ProjectPill } from "../../src/ipc/bindings/ProjectPill";
import type { RegistryLogin } from "../../src/ipc/bindings/RegistryLogin";
import type { SavedProject } from "../../src/ipc/bindings/SavedProject";
import type { SettingsSnapshot } from "../../src/ipc/bindings/SettingsSnapshot";
import type { UploadProgress } from "../../src/ipc/bindings/UploadProgress";
import { UPLOAD_EVENT } from "../../src/ipc/client";
import { STUB_MANIFEST } from "./stub-import";
import { PlaceLibraryStub } from "./stub-place-library";

const HOME = "/Users/me/.nanosandbox";

/** What "Open folder" picks. */
export const STUB_FOLDER = "/Users/me/code/new-project";
/** What a file picker picks. */
export const STUB_FILES = ["/Users/me/notes.md"];

/** The sketch's project menu: nanosandbox ⎇ main, webshop ⎇ dev, docs-site (no branch). */
function pill(path: string): ProjectPill {
  const name = path.replace(/\/+$/, "").split("/").pop() ?? path;
  const branch = path === STUB_FOLDER || name === "docs-site" ? null : name === "webshop" ? "dev" : "main";
  return { path, name, branch };
}

declare global {
  interface Window {
    /** The window commands the toolbar's controls sent (e2e asserts on them). */
    __NSB_WINDOW_CALLS__?: string[];
    /** Ends the copy of a repository that runs. */
    __NSB_COPY_GO__?: () => void;
    /** The last `quit_guard_set`: the editor drawer has unsaved edits. */
    __NSB_EDITS_UNSAVED__?: boolean;
  }
}

function folder(path: string, exists = true): ProjectFolder {
  const { name, branch } = pill(path);
  const git = exists && branch !== null;
  return { path, exists, git, address: git ? `https://github.com/acme/${name}.git` : null, branch: git ? branch : null };
}

/** A project of one folder, last used `hours` ago. */
function project(path: string, hours: number, exists = true): ProjectEntry {
  return { id: path, name: pill(path).name, folders: [folder(path, exists)], repositories: [], last_used_ms: Date.now() - hours * 3_600_000 };
}

function repository(address: string): ProjectEntry["repositories"][number] {
  return { address, name: address.replace(/\.git$/, "").split("/").slice(-2).join("/"), copy: null };
}

/** The project with more than one of each. */
const SHOP: ProjectEntry = {
  id: "web-shop",
  name: "Web shop",
  folders: [folder("~/devdone-labs/webshop"), folder("~/devdone-labs/webshop-api")],
  repositories: [repository("https://github.com/acme/shop.git"), repository("https://github.com/acme/billing.git")],
  last_used_ms: Date.now() - 5 * 3_600_000
};

declare global {
  interface Window {
    /** The projects asked for in a place, in order. */
    __NSB_PLACE_PROJECTS__?: PlaceProjectForm[];
    /** The home of each project of this computer. */
    __NSB_PLACE_HOME__?: PlaceHome;
    /** The name that a project of a place got elsewhere before the next change of it. */
    __NSB_PLACE_CHANGED__?: string;
    /** Each change of what a project gets. */
    __NSB_GIVEN__?: { project: string; picks: Record<string, boolean> }[];
    /** The next `project_give` fails. */
    __NSB_GIVE_FAILS__?: boolean;
  }
}

/** Window commands are recorded, never acted on. */
const WINDOW_COMMANDS = new Set(["close", "destroy", "minimize", "toggle_maximize", "set_fullscreen", "is_fullscreen", "is_maximized"]);

/** What a project can get; `given`: the ids that it gets beside what all get. */
function getsOf(given: readonly string[]): AddOnGets[] {
  const e = (id: string, about: string | null, more: Partial<AddOnGetsEntry> = {}): AddOnGetsEntry => ({ id, name: id, about, secret: false, given: null, on: given.includes(id), slot: null, held: null, ...more });
  const held = { on: false, held: "Offered in every project. Change that where it is listed in the library." };
  return [
    { kind: "skills", off: null, entries: [e("release-notes", "Writes release notes from commits", held), e("sql-conventions", "How we name tables and columns")] },
    { kind: "mcp", off: null, entries: [e("github", "Issues and pull requests"), e("sentry", "Errors of our apps")] },
    { kind: "variables", off: null, entries: [e("staging key", "API_KEY", { secret: true, slot: "API_KEY" }), e("test key", "API_KEY", { slot: "API_KEY" })] },
    { kind: "artifacts", off: null, entries: [e("logo.png", null)] }
  ];
}


/** Stateful page data: the selected project sticks. */
export class PagesStub {
  private selected: string | null;
  private nextUpload = 1;
  private readonly library = new PlaceLibraryStub();
  private projects: ProjectEntry[];

  constructor(
    selected: string | null,
    private readonly bootstrap: AppBootstrap
  ) {
    this.selected = selected;
    const code = "~/devdone-labs";
    this.projects = [project(`${code}/nanosandbox`, 1), SHOP, project(`${code}/docs-site`, 26), project(`${code}/old-demo`, 1400, false)];
  }

  private settings(): SettingsSnapshot {
    return {
      app_version: this.bootstrap.version,
      platform: "macos",
      runtime: { ...this.bootstrap.runtime, helper_socket: `${HOME}/desktop/helper.sock`, runtime_exe: `${HOME}/desktop/runtime/0.3.0/bin/nanosb-runtime` },
      runtime_error: null,
      nanosb_home: HOME,
      desktop_dir: `${HOME}/desktop`,
      workspace_file: `${HOME}/desktop/workspace.json`,
      recent_file: `${HOME}/desktop/recent.json`,
      settings_file: `${HOME}/desktop/settings.json`,
      logs_dir: `${HOME}/sandboxes`,
      license: "Apache-2.0",
      repository: "https://github.com/nanosandboxai/nanosandbox",
      docs: "https://nanosandboxai.github.io"
    };
  }

  /** `fs_upload`: report progress, then done, on `app://upload`. */
  private upload(sandbox: string, paths: string[], dest: string): { upload_id: number } {
    const upload_id = this.nextUpload++;
    const file = `${dest}/${paths[0]?.split("/").pop() ?? "file"}`;
    const base: UploadProgress = { upload_id, sandbox, file, sent: 0, total: 4096, done: false, error: null, skipped: [] };
    setTimeout(() => void emit(UPLOAD_EVENT, { ...base, sent: 2048 }), 30);
    setTimeout(() => void emit(UPLOAD_EVENT, { ...base, sent: 4096, done: true }), 300);
    return { upload_id };
  }

  /** The logins of private registries (Images, Registries). */
  private logins: RegistryLogin[] = [{ registry: "ghcr.io", username: "dana" }];

  /** `project_copy`: 40 % at once, done when `__NSB_COPY_GO__` is called or it is cancelled; an address with "private" wants a sign-in. */
  private stopCopy: (() => void) | null = null;
  private copy(args: Record<string, unknown>): Promise<CopiedProject | null> {
    const address = String(args.address);
    if (address.includes("private")) {
      return Promise.reject({ code: "Conflict", message: "github.com wants a sign-in, or doesn't let you read this repository. The app uses the Git sign-in of this computer: check that git clone works in a terminal" } satisfies ApiError);
    }
    (args.onProgress as Channel<CopyProgress>).onmessage({ step: "Copying the repository", percent: 40 });
    return new Promise((resolve) => {
      this.stopCopy = () => resolve(null);
      window.__NSB_COPY_GO__ = () => resolve({ path: `${HOME}/projects/${repository(address).name.split("/").pop()}`, submodules: address.includes("shop") });
    });
  }

  private pill(id: string): ProjectPill {
    const p = this.projects.find((x) => x.id === id);
    const [place, its] = id.split("/");
    const away = window.__NSB_ADDON__?.places.find((x) => x.id === place)?.projects?.find((x) => x.id === its);
    if (away) return { path: id, name: away.name, branch: null };
    return { ...pill(id), ...(p ? { name: p.name, branch: p.folders.length === 1 ? p.folders[0].branch : null } : {}) };
  }

  private save(form: ProjectForm): SavedProject {
    if (this.projects.some((p) => p.id !== form.id && p.name.toLowerCase() === form.name.toLowerCase())) throw { code: "Conflict", message: `Name: There is a project named ${form.name} already` } satisfies ApiError;
    const id = form.id ?? form.name.toLowerCase().replace(/[^a-z0-9]+/g, "-");
    const saved: ProjectEntry = { id, name: form.name, folders: form.folders.map((f) => folder(f)), repositories: form.repositories.map(repository), last_used_ms: 0, ...(form.image ? { image: form.image } : {}) };
    this.projects = form.id === null ? [saved, ...this.projects] : this.projects.map((p) => (p.id === id ? { ...saved, last_used_ms: p.last_used_ms } : p));
    return { id, projects: this.projects };
  }

  /** `place_project_new`: the add-on shows it at once. A name that is there already, or has "taken" in it, is refused. */
  private placeNew(form: PlaceProjectForm): SavedProject {
    (window.__NSB_PLACE_PROJECTS__ ??= []).push(form);
    if (form.name.includes("taken")) throw { code: "Conflict", message: "Another project has this name. Choose another one." } satisfies ApiError;
    if (form.repositories.some((r) => r.address.includes("private"))) throw { code: "Conflict", message: "Acme Lab can't read a repository of this project." } satisfies ApiError;
    if (form.image?.includes("refused")) throw { code: "Conflict", message: "The project is saved, but not its image. You didn't confirm it in the browser." } satisfies ApiError;
    const view = window.__NSB_ADDON__;
    const its = { id: "p-new", name: form.name, revision: "1", agent: form.agent || null, repositories: form.repositories, last_used_ms: null };
    if (view) {
      window.__NSB_ADDON__ = { ...view, places: view.places.map((p) => (p.id === form.place ? { ...p, projects: [...(p.projects ?? []), its] } : p)) };
      window.__NSB_ADDON_SHOW__?.(window.__NSB_ADDON__);
    }
    this.projects = this.projects.map((p) => (p.id === form.from ? { ...p, moved: { place: form.place, project: its.id } } : p));
    return { id: form.from ?? `${form.place}/${its.id}`, projects: this.projects };
  }

  /** What was given to each project. */
  private gives: Record<string, string[]> = {};

  private give(project: string, picks: Record<string, boolean>): null {
    const kept = (this.gives[project] ?? []).filter((id) => picks[id] !== false);
    this.gives[project] = [...new Set([...kept, ...Object.keys(picks).filter((id) => picks[id])])];
    (window.__NSB_GIVEN__ ??= []).push({ project, picks });
    return null;
  }

  /** The project `id` of a place, put as `next` says; null deletes it. */
  private placePut(place: string, id: string, next: Partial<AddOnProject> | null): void {
    const view = window.__NSB_ADDON__;
    if (!view) return;
    const put = (list: AddOnProject[]) => list.flatMap((p) => (p.id !== id ? [p] : next === null ? [] : [{ ...p, ...next }]));
    window.__NSB_ADDON__ = { ...view, places: view.places.map((p) => (p.id === place ? { ...p, projects: put(p.projects ?? []) } : p)) };
    window.__NSB_ADDON_SHOW__?.(window.__NSB_ADDON__);
  }

  /** `place_project_form`, _change and _delete; `__NSB_PLACE_CHANGED__` is a name it got elsewhere before the next change. */
  private placeAct(cmd: string, args: Record<string, unknown>): unknown {
    const form = args.form as PlaceProjectForm | undefined;
    const [place, id] = [String(form?.place ?? args.place), String(form?.id ?? args.project)];
    const size: AddOnField = { id: "size", label: "Size", help: null, problem: null, kind: "choice", choices: [{ value: "", label: "Chosen at each launch" }, { value: "2x4096", label: "2 CPU, 4 GB" }], value: "" };
    const its = window.__NSB_ADDON__?.places.find((p) => p.id === place)?.projects?.find((p) => p.id === id);
    if (cmd === "place_project_form") {
      return { name: its?.name ?? "", repositories: its?.repositories ?? [], revision: its?.revision ?? null, agents: ["claude", "codex"], agent: its?.agent ?? null, image: null, fields: [size], gets: getsOf(this.gives[`${place}/${id}`] ?? []) } satisfies PlaceProjectSheet;
    }
    if (form) {
      (window.__NSB_PLACE_PROJECTS__ ??= []).push(form);
      if (its?.revision === args.revision) this.give(`${place}/${id}`, form.picks);
    }
    const elsewhere = window.__NSB_PLACE_CHANGED__;
    if (elsewhere !== undefined) {
      delete window.__NSB_PLACE_CHANGED__;
      this.placePut(place, id, { name: elsewhere, revision: "9" });
    }
    if (elsewhere !== undefined || its?.revision !== args.revision) throw { code: "Changed", message: "The project was changed meanwhile." } satisfies ApiError;
    this.placePut(place, id, form ? { name: form.name, agent: form.agent || null, repositories: form.repositories, revision: "10" } : null);
    return null;
  }

  /** Answer this module's commands; `undefined` for any other. */
  handle(cmd: string, args: Record<string, unknown>): unknown {
    switch (cmd) {
      case "settings_snapshot":
        return this.settings();
      case "settings_reveal":
        return null;
      case "project_current":
        return this.selected === null ? null : this.pill(this.selected);
      case "project_pills":
        return (Array.isArray(args.paths) ? args.paths : []).map((p) => this.pill(String(p)));
      case "project_select":
        this.selected = typeof args.path === "string" ? args.path : null;
        return this.selected === null ? null : this.pill(this.selected);
      case "projects_list":
        return this.projects;
      case "project_add": {
        const path = String(args.path);
        this.projects = [project(path, 0), ...this.projects.filter((p) => p.id !== path)];
        return this.projects;
      }
      case "project_gets":
        return getsOf(this.gives[String(args.project)] ?? []);
      case "project_give":
        if (window.__NSB_GIVE_FAILS__) {
          delete window.__NSB_GIVE_FAILS__;
          throw { code: "NotFound", message: "One of the chosen entries is no longer in the library" } satisfies ApiError;
        }
        return this.give(String(args.project), args.picks as Record<string, boolean>);
      case "project_save":
        return this.save(args.form as ProjectForm);
      case "place_image_check": {
        const image = String(args.image);
        const good = image.includes("good");
        return { good, text: good ? "Acme Lab can use this image." : "Needs a login. ghcr.io shows it to nobody without one.", login: !good } satisfies PlaceImage;
      }
      case "place_project_new":
        return this.placeNew(args.form as PlaceProjectForm);
      case "place_project_form":
      case "place_project_change":
      case "place_project_delete":
        return this.placeAct(cmd, args);
      case "place_library":
      case "place_library_entry":
      case "place_library_save":
      case "place_library_asked":
      case "place_library_again":
      case "place_library_cancel":
      case "place_library_delete":
      case "place_library_sign_in":
      case "place_library_sign_out":
        return this.library.act(cmd, args);
      case "place_project_back":
        this.projects = this.projects.map(({ moved, ...p }) => (p.id === args.id ? p : { ...p, ...(moved ? { moved } : {}) }));
        return this.projects;
      case "place_home":
        return window.__NSB_PLACE_HOME__ ?? null;
      case "project_left": {
        const p = this.projects.find((x) => x.id === args.id);
        return {
          folders: (p?.folders ?? []).map((f, i) => ({ path: f.path, address: i === 0 ? "https://github.com/acme/webshop" : null, stays: i === 0 ? ["2 commits that aren't pushed"] : [] })),
          repositories: (p?.repositories ?? []).map((r) => r.address),
          only_here: []
        } satisfies ProjectLeft;
      }
      case "project_folder_look": {
        const path = String(args.folder);
        if (path.includes("nowhere")) throw { code: "NotFound", message: "Folder: No folder at this path" } satisfies ApiError;
        return folder(path);
      }
      case "project_repository_look": {
        const address = String(args.address);
        if (address.includes("secret")) return { access: "none", branches: [], base: null, problem: "Not found or no access. Check the address, and that git clone works in a terminal." };
        const here = /^[/~]/.test(address);
        return { access: here ? null : address.includes("billing") ? "private" : "public", branches: ["main", "next"], base: "main", problem: null };
      }
      case "project_repositories":
        return [
          { name: "acme/billing", address: "https://github.com/acme/billing.git", private: true },
          { name: "acme/shop", address: "https://github.com/acme/shop.git", private: false }
        ];
      case "registry_logins":
        return this.logins;
      case "registry_login_save":
        this.logins = [...this.logins.filter((l) => l.registry !== args.registry), { registry: String(args.registry), username: String(args.username) }].sort((a, b) => a.registry.localeCompare(b.registry));
        return this.logins;
      case "registry_login_remove":
        this.logins = this.logins.filter((l) => l.registry !== args.registry);
        return this.logins;
      case "pane_file_history":
        return { commits: [
          { id: "3f2a9c1".padEnd(40, "0"), title: "Retry the connection once", author: "Dana", at_ms: Date.now() - 25 * 60_000 },
          { id: "b81d077".padEnd(40, "0"), title: "Add the checkout page", author: "Kim", at_ms: Date.now() - 3 * 86_400_000 }
        ], more: false };
      case "pane_file_commit":
        return { type: "text", whole: false, too_large: false, cut: false, lines: [
          { kind: " ", text: "export async function connect() {", old: 4, new: 4 },
          { kind: "-", text: "  return open(url);", old: 5, new: null },
          { kind: "+", text: "  return open(url).catch(() => open(url));", old: null, new: 5 },
          { kind: " ", text: "}", old: 6, new: 6 }
        ] };
      case "project_copy":
        return this.copy(args);
      case "project_copy_cancel":
        this.stopCopy?.();
        return null;
      case "project_forget":
        this.projects = this.projects.filter((p) => p.id !== args.path);
        if (this.selected === args.path) this.selected = null;
        return this.projects;
      case "project_reveal":
        return null;
      case "plugin:dialog|open": {
        const options = (args.options ?? {}) as { directory?: boolean; title?: string; filters?: { extensions: string[] }[] };
        if (options.filters?.some((f) => f.extensions.includes("yml"))) return STUB_MANIFEST;
        if (options.title?.endsWith(".env file")) return STUB_ENV_FILE;
        return options.directory ? STUB_FOLDER : STUB_FILES;
      }
      case "fs_upload":
        return this.upload(String(args.sandbox), Array.isArray(args.hostPaths) ? args.hostPaths.map(String) : [], String(args.dest));
      case "window_zoom":
        // The core's zoom (macOS Fill); a bar double-click follows the system setting.
        (window.__NSB_WINDOW_CALLS__ ??= []).push(args.doubleClick ? "window_zoom:bar" : "window_zoom");
        return null;
      case "quit_guard_set":
        // The editor drawer's unsaved edits, as ⌘Q would ask about them.
        window.__NSB_EDITS_UNSAVED__ = args.unsaved === true;
        return null;
      case "discards_run":
        return false;
      case "app_quit":
        (window.__NSB_WINDOW_CALLS__ ??= []).push("app_quit");
        return null;
      default: {
        const win = /^plugin:window\|(.+)$/.exec(cmd)?.[1];
        if (win === undefined || !WINDOW_COMMANDS.has(win)) return undefined;
        (window.__NSB_WINDOW_CALLS__ ??= []).push(win === "set_fullscreen" ? `${win}:${String(args.value)}` : win);
        return win === "is_fullscreen" || win === "is_maximized" ? false : null;
      }
    }
  }
}
