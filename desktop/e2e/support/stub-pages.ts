// Test-only stub data for the Secrets and Settings pages, the toolbar's
// project menu and window controls, file pickers and upload progress (see
// ipc-stub.ts).
import { STUB_ENV_FILE } from "./stub-settings";
import { emit } from "@tauri-apps/api/event";
import type { AppBootstrap } from "../../src/ipc/bindings/AppBootstrap";
import type { ProjectPill } from "../../src/ipc/bindings/ProjectPill";
import type { SecretRow } from "../../src/ipc/bindings/SecretRow";
import type { SecretsOverview } from "../../src/ipc/bindings/SecretsOverview";
import type { SettingsSnapshot } from "../../src/ipc/bindings/SettingsSnapshot";
import type { UploadProgress } from "../../src/ipc/bindings/UploadProgress";
import { UPLOAD_EVENT } from "../../src/ipc/client";
import { STUB_MANIFEST } from "./stub-import";

const HOME = "/Users/me/.nanosandbox";

/** What "Open folder" picks. */
export const STUB_FOLDER = "/Users/me/code/new-project";
/** What a file picker picks. */
export const STUB_FILES = ["/Users/me/notes.md"];

/** The sketch's project menu: nanosandbox ⎇ main, cloud ⎇ dev, nanosandbox-shim (no branch). */
function pill(path: string): ProjectPill {
  const name = path.replace(/\/+$/, "").split("/").pop() ?? path;
  const branch = path === STUB_FOLDER || name === "nanosandbox-shim" ? null : name === "cloud" ? "dev" : "main";
  return { path, name, branch };
}

declare global {
  interface Window {
    /** The window commands the toolbar's controls sent (e2e asserts on them). */
    __NSB_WINDOW_CALLS__?: string[];
  }
}

/** Window commands are recorded, never acted on. */
const WINDOW_COMMANDS = new Set(["close", "minimize", "toggle_maximize", "set_fullscreen", "is_fullscreen"]);

/** Stateful page data: secrets set/removed and the selected project stick. */
export class PagesStub {
  private secrets: SecretRow[] = [
    { sandbox: "claude-a3f9c1", key: "GITHUB_TOKEN" },
    { sandbox: "codex-7be210", key: "GITHUB_TOKEN" },
    { sandbox: "codex-7be210", key: "OPENAI_API_KEY" },
    { sandbox: "pg-test", key: "POSTGRES_PASSWORD" }
  ];
  private selected: string | null;
  private nextUpload = 1;

  constructor(
    project: string | null,
    private readonly running: string[],
    private readonly bootstrap: AppBootstrap
  ) {
    this.selected = project;
  }

  private overview(): SecretsOverview {
    const sandboxes = [...this.running].sort();
    const rows = this.secrets
      .filter((r) => sandboxes.includes(r.sandbox))
      .sort((a, b) => a.sandbox.localeCompare(b.sandbox) || a.key.localeCompare(b.key));
    return { sandboxes, rows, failed: [] };
  }

  private settings(): SettingsSnapshot {
    return {
      app_version: this.bootstrap.version,
      platform: "macos",
      runtime: { ...this.bootstrap.runtime, helper_socket: `${HOME}/helper.sock`, runtime_exe: `${HOME}/bin/nanosb-runtime` },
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

  /** Answer this module's commands; `undefined` for any other. */
  handle(cmd: string, args: Record<string, unknown>): unknown {
    switch (cmd) {
      case "secrets_overview":
        return this.overview();
      case "secret_set": {
        const sandbox = String(args.sandbox);
        const key = String(args.key);
        if (!this.secrets.some((r) => r.sandbox === sandbox && r.key === key)) this.secrets.push({ sandbox, key });
        return null;
      }
      case "secret_remove":
        this.secrets = this.secrets.filter((r) => !(r.sandbox === args.sandbox && r.key === args.key));
        return null;
      case "settings_snapshot":
        return this.settings();
      case "settings_reveal":
        return null;
      case "project_current":
        return this.selected === null ? null : pill(this.selected);
      case "project_pills":
        return (Array.isArray(args.paths) ? args.paths : []).map((p) => pill(String(p)));
      case "project_select":
        this.selected = typeof args.path === "string" ? args.path : null;
        return this.selected === null ? null : pill(this.selected);
      case "plugin:dialog|open": {
        const options = (args.options ?? {}) as { directory?: boolean; title?: string; filters?: { extensions: string[] }[] };
        if (options.filters?.some((f) => f.extensions.includes("yml"))) return STUB_MANIFEST;
        if (options.title?.endsWith(".env file")) return STUB_ENV_FILE;
        return options.directory ? STUB_FOLDER : STUB_FILES;
      }
      case "fs_upload":
        return this.upload(String(args.sandbox), Array.isArray(args.hostPaths) ? args.hostPaths.map(String) : [], String(args.dest));
      case "fs_upload_workspace":
        return this.upload(String(args.sandbox), Array.isArray(args.hostPaths) ? args.hostPaths.map(String) : [], "/home/developer/.uploads");
      default: {
        const win = /^plugin:window\|(.+)$/.exec(cmd)?.[1];
        if (win === undefined || !WINDOW_COMMANDS.has(win)) return undefined;
        (window.__NSB_WINDOW_CALLS__ ??= []).push(win === "set_fullscreen" ? `${win}:${String(args.value)}` : win);
        return win === "is_fullscreen" ? false : null;
      }
    }
  }
}
