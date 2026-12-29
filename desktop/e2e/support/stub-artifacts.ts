// Test-only stub data for the Artifacts library and the files of a sandbox:
// what commands/artifacts.rs answers. Never in the app's bundle.
import { emit } from "@tauri-apps/api/event";
import { UPLOAD_EVENT } from "../../src/ipc/client";
import type { ArtifactEntry } from "../../src/ipc/bindings/ArtifactEntry";
import type { ArtifactInput } from "../../src/ipc/bindings/ArtifactInput";
import type { ChosenFile } from "../../src/ipc/bindings/ChosenFile";
import type { Given } from "../../src/ipc/bindings/Given";
import type { KeepArtifact } from "../../src/ipc/bindings/KeepArtifact";
import type { NewArtifact } from "../../src/ipc/bindings/NewArtifact";
import type { SandboxArtifact } from "../../src/ipc/bindings/SandboxArtifact";
import type { UploadProgress } from "../../src/ipc/bindings/UploadProgress";

declare global {
  interface Window {
    /** The library starts empty. */
    __NSB_NO_ARTIFACTS__?: boolean;
  }
}

const DIR = "/home/developer/.uploads";
const DAY = 86_400_000;
const nameOf = (path: string) => path.split("/").pop() ?? path;
const err = (code: string, message: string) => ({ code, message });

function entry(n: number, name: string, size: number, given: Given, days: number): ArtifactEntry {
  return { id: `0000000000000a0${n}`, name, size, content_hash: String(n).repeat(64), given, changed_ms: Date.now() - days * DAY };
}

function file(name: string, size: number, more: Partial<SandboxArtifact> = {}): SandboxArtifact {
  return { name, path: `${DIR}/${name}`, size, library: null, newer: false, changed: false, missing: false, ...more };
}

export class ArtifactsStub {
  private entries: ArtifactEntry[] = window.__NSB_NO_ARTIFACTS__
    ? []
    : [
        entry(1, "style-guide.md", 14_200, { to: "all" }, 2),
        entry(2, "orders-sample.csv", 2_400_000, { to: "projects", paths: ["/Users/me/code/nanosandbox"] }, 9),
        entry(3, "brand-logo.svg", 5_300, { to: "picked" }, 21)
      ];
  private readonly boxes = new Map<string, SandboxArtifact[]>();
  private upload = 900;

  /** A sandbox that nobody touched has the default file and one of its own. */
  private box(sandbox: string): SandboxArtifact[] {
    let files = this.boxes.get(sandbox);
    if (!files) {
      const lib = this.entries.find((e) => e.name === "style-guide.md");
      files = lib ? [file(lib.name, lib.size, { library: lib.id }), file("notes from call.txt", 830)] : [];
      this.boxes.set(sandbox, files);
    }
    return files;
  }

  private add(sandbox: string, more: SandboxArtifact[]): void {
    this.boxes.set(sandbox, [...this.box(sandbox).filter((f) => !more.some((m) => m.name === f.name)), ...more]);
  }

  private save(name: string, size: number, given: Given, replace: boolean): ArtifactEntry {
    const old = this.entries.find((e) => e.name === name);
    if (old && !replace) throw err("Conflict", `Your library has ${name} already`);
    const id = old?.id ?? `000000000000b${String(this.upload++).padStart(3, "0")}`;
    const next: ArtifactEntry = { id, name, size, content_hash: "f".repeat(64), given: old?.given ?? given, changed_ms: Date.now() };
    this.entries = old ? this.entries.map((e) => (e.id === id ? next : e)) : [...this.entries, next];
    return next;
  }

  private put(sandbox: string, ids: string[], paths: string[]): unknown {
    const more = [...ids.flatMap((id) => this.entries.filter((e) => e.id === id).map((e) => file(e.name, e.size, { library: e.id }))), ...paths.map((p) => file(nameOf(p), 4096))];
    const upload_id = this.upload++;
    const base: UploadProgress = { upload_id, sandbox, file: more[0]?.path ?? "", sent: 0, total: 8192, done: false, error: null, skipped: [] };
    setTimeout(() => void emit(UPLOAD_EVENT, { ...base, sent: 4096 }), 30);
    setTimeout(() => {
      this.add(sandbox, more);
      void emit(UPLOAD_EVENT, { ...base, sent: 8192, done: true });
    }, 200);
    return { upload_id, paths: more.map((m) => m.path) };
  }

  /** Answer this module's commands; `undefined` for any other. */
  handle(cmd: string, args: Record<string, unknown>): unknown {
    const sandbox = String(args.sandbox);
    const name = String(args.name);
    switch (cmd) {
      case "artifacts_list":
        return this.entries.map((e) => ({ entry: e, used_by: e.name === "style-guide.md" ? ["claude-a3f9c1", "codex-5b8d14"] : [] }));
      case "artifacts_check":
        return (args.paths as string[]).map((path): ChosenFile => ({ path, name: nameOf(path), size: 4096, problem: path.endsWith("/") || !nameOf(path).includes(".") ? "Folders can't be added. Add the files in it." : null }));
      case "artifacts_add":
        return (args.items as NewArtifact[]).map((i) => {
          this.save(i.name, 4096, args.given as Given, i.replace);
          return { name: i.name, error: null };
        });
      case "artifact_save": {
        const input = args.input as ArtifactInput;
        this.entries = this.entries.map((e) => (e.id === input.id ? { ...e, name: input.name, given: input.given, ...(input.path === null ? {} : { size: 4096, changed_ms: Date.now() }) } : e));
        return this.entries.find((e) => e.id === input.id);
      }
      case "artifact_delete":
        this.entries = this.entries.filter((e) => e.id !== args.id);
        return null;
      case "artifact_export":
        return `${String(args.folder)}/${this.entries.find((e) => e.id === args.id)?.name ?? ""}`;
      case "sandbox_artifacts":
        return this.box(sandbox);
      case "sandbox_artifacts_put":
        return this.put(sandbox, args.ids as string[], args.paths as string[]);
      case "sandbox_artifact_update":
        this.boxes.set(
          sandbox,
          this.box(sandbox).map((f) => (f.name === name ? { ...f, newer: false, changed: false, missing: false } : f))
        );
        return "done";
      case "sandbox_artifact_remove":
        this.boxes.set(
          sandbox,
          this.box(sandbox).filter((f) => f.name !== name)
        );
        return null;
      case "sandbox_artifact_keep": {
        const input = args.input as KeepArtifact;
        const kept = this.save(input.name, 830, input.given, input.replace);
        if (input.output === null) this.add(input.sandbox, [file(kept.name, kept.size, { library: kept.id })]);
        return kept;
      }
      default:
        return undefined;
    }
  }
}
