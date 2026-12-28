// Plain-language errors. An `ApiError` from the core carries a UI class
// (`code`) and the runtime's message, which often starts with a protocol
// code (`invalid_state: host disk too full (785 MiB free, need at least
// 2048 MiB); free disk space`). `humanError` turns it into a title and one
// sentence a person can act on, with an action when there is an obvious one;
// the raw `code: message` goes only into the bell entry. No `snake_case:`
// prefix ever reaches the UI.
import type { ApiError } from "./ipc/bindings/ApiError";
import { toApiError } from "./ipc/client";
import { notify, type Notice, type NoticeAction } from "./notices";
import type { RuntimeState } from "./ipc/bindings/RuntimeState";
import { RUNTIME_ACTION_EVENT, currentCanRepair, currentRuntimeState } from "./runtime-state";

/** Ask the shell to show a Settings section (the "Open storage" action). */
export const OPEN_SETTINGS_EVENT = "nsb-open-settings";

/** The Settings section an error (or the New sandbox sheet's Credentials row) points at. */
export type SettingsTarget = "storage" | "keys";

/** Show Settings → `section` (handled by the shell). */
export function openSettings(section: SettingsTarget): void {
  window.dispatchEvent(new CustomEvent<SettingsTarget>(OPEN_SETTINGS_EVENT, { detail: section }));
}

export interface HumanError {
  title: string;
  detail: string;
  action?: NoticeAction;
  /** `Code: message` as the core sent it (bell details only). */
  raw: string;
}

/** Wire codes (crates/protocol `ErrorCode::as_str`) and client prefixes the runtime puts in front of a message. */
const PREFIX = /^(?:[a-z]+(?:_[a-z]+)*|connect failed|io error|timed out|unexpected response):\s+/;

/** `MiB` as people read it: "785 MB", "2 GB", "1.5 GB". */
export function mib(n: number): string {
  if (n < 1024) return `${n} MB`;
  const gb = Math.round((n / 1024) * 10) / 10;
  return `${gb} GB`;
}

/** The message without its code prefixes, as a sentence: a plain first word capitalised, ending in a period. */
export function plainMessage(message: string): string {
  let m = message.trim().split("\n", 1)[0].trim();
  for (let p = m.match(PREFIX); p; p = m.match(PREFIX)) m = m.slice(p[0].length);
  if (m === "") return "";
  // Capitalise a plain first word only: a file or key name keeps its case.
  if (/^[a-z]+\b(?![.\/_-])/.test(m)) m = m[0].toUpperCase() + m.slice(1);
  return /[.!?]$/.test(m) ? m : `${m}.`;
}

const storage: NoticeAction = { label: "Open storage", run: () => openSettings("storage") };

/** Runtime admission refusals (crates/host `AdmissionError`), by their message. */
function admission(message: string): Omit<HumanError, "raw"> | null {
  let m = message.match(/host disk too full \((\d+) MiB free, need at least (\d+) MiB\)/);
  if (m) {
    return { title: "Not enough disk space to start a sandbox", detail: `${mib(Number(m[1]))} free, ${mib(Number(m[2]))} needed.`, action: storage };
  }
  m = message.match(/sandbox VM cap reached \((\d+)\/(\d+) running\)/);
  if (m) return { title: "Too many sandboxes running", detail: `${m[1]} of ${m[2]} allowed are running. Stop one and try again.` };
  m = message.match(/host memory budget exceeded \(need (\d+) MiB, (\d+) MiB available\)/);
  if (m) return { title: "Not enough memory to start a sandbox", detail: `${mib(Number(m[1]))} needed, ${mib(Number(m[2]))} available.` };
  m = message.match(/host CPU budget exceeded \(need (\d+), (\d+) available\)/);
  if (m) return { title: "Not enough CPUs to start a sandbox", detail: `${m[1]} needed, ${m[2]} available.` };
  return null;
}

/**
 * A create or start that failed because a runtime file is missing or can't
 * be loaded (the host's "exec agent not found at …", the runtime's
 * "libkrunfw… not found", "gvproxy binary not found", and libkrun's own boot
 * failure: "Couldn't find or load libkrunfw…", "krun_start_enter failed
 * with code -2"), in plain words; null for anything else. Its notification
 * offers Repair installation / Open runtime settings.
 */
export function runtimeFilesSentence(message: string): string | null {
  // The runtime program itself (the supervisor's executable) is gone: the
  // core names its path; the host's bare spawn error does not.
  const program = message.match(/The runtime program is missing \((.+?)\)/);
  if (program) return `The runtime program is missing (${program[1]}). Repair the installation or restart the app.`;
  if (/Failed to spawn supervisor: No such file or directory/.test(message)) return "The runtime program is missing. Repair the installation or restart the app.";
  const agent = message.match(/exec agent not found at (.+?)\/exec-agent(?=;|$)/m);
  if (agent) return `The runtime files are incomplete: exec-agent is missing from ${agent[1]}.`;
  const load = message.match(/Couldn't find or load (libkrunfw[\w.+-]*)/);
  if (load) return `The VM could not start: ${load[1].replace(/\.$/, "")} could not be loaded.`;
  // libkrun's ENOENT with no line naming the file: a file it loads is missing.
  if (/krun_start_enter failed with code -2\b/.test(message)) return "The VM could not start: a runtime file it loads is missing.";
  if (/libkrunfw[\w.]* not found/i.test(message)) return "The runtime files are incomplete: libkrunfw is missing.";
  if (/gvproxy binary not found/i.test(message)) return "The runtime files are incomplete: gvproxy is missing.";
  return null;
}

/**
 * A start that failed because the VM exited or its supervisor stopped (the
 * supervisor's recorded `state.json` failure, or the VM's last log lines),
 * in plain words; null for anything else.
 */
export function vmFailureSentence(message: string): string | null {
  // The guest found it (vm_log.rs, `DISK_DAMAGED`).
  if (/the sandbox's disk is damaged/.test(message)) return "Its disk is damaged. Recreate gives it a new one; conversations and sign-ins stay, installed packages are lost. Where Recreate is not offered, run nanosb restart --new-disk with its name.";
  // (`own_disk::NOT_BELIEVED`)
  if (/the size that the sandbox's disk says it has is not believed/.test(message)) return "Its disk says that it is larger than it was made, which something in the sandbox may have changed. A larger disk limit lets it start; Recreate gives it a new disk and keeps the old one in its folder.";
  // (`ROOT_IMAGE_CHANGED`)
  if (/the disk image of the root is another one/.test(message)) return "The disk image it was made from has changed. Put the old one or a copy of it back, or run nanosb restart --new-disk with its name: conversations and sign-ins stay, and its old disk with the installed packages is kept in its folder.";
  if (/the shared disk of the sandbox's image is damaged/.test(message)) return "The disk of its image is damaged, not its own. Stop every sandbox and delete the ext4 folder in the nanosandbox home; it is built again.";
  if (/a disk mounted in the sandbox \(\w+\) is damaged/.test(message)) return "A disk mounted in it is damaged, not its own: Docker's data disk or a mounted disk image.";
  const lib = message.match(/Couldn't find or load ([\w.+-]+)/);
  if (lib) return `The VM could not start: ${lib[1].replace(/\.$/, "")} could not be loaded.`;
  if (/the VM exited(?: \(code -?\d+\))? before its guest agent answered/.test(message)) return "The VM stopped before the sandbox was ready.";
  const code = message.match(/the VM exited \(code (-?\d+)\)/);
  if (code) return `The VM stopped (exit code ${code[1]}).`;
  if (/its supervisor exited/.test(message)) return "The sandbox stopped while it was starting.";
  return null;
}

/** Ask the shell to repair the installation (it confirms first). */
export function requestRepair(): void {
  window.dispatchEvent(new CustomEvent<"repair">(RUNTIME_ACTION_EVENT, { detail: "repair" }));
}

/** What fixes missing runtime files: Repair installation when the app has a bundle, else Settings → Runtime & storage. */
export function runtimeFilesAction(): NoticeAction {
  return currentCanRepair() ? { label: "Repair installation", run: requestRepair } : { label: "Open runtime settings", run: () => openSettings("storage") };
}

/**
 * Why the runtime could not be reached, by what it is doing (the app starts
 * and restarts it by itself): starting / restarting, the reason it needs
 * attention, else the core's own words. Never "restart the app".
 */
export function unavailableSentence(state: RuntimeState | null, message = ""): string {
  switch (state?.kind) {
    case "Starting":
      return "The runtime is starting — this takes a moment.";
    case "Restarting":
      return "The runtime is restarting — this takes a moment.";
    case "NeedsAttention":
      return plainMessage(state.reason) || "The runtime needs attention. Restart it, or repair the installation.";
    default: {
      const own = plainMessage(message);
      return /restarting|starting/i.test(own) ? own : "The runtime could not be reached. It restarts by itself — try again in a moment.";
    }
  }
}

/** One sentence per class of failure, by the code and the message's own prefix. */
function sentence(e: ApiError): string {
  const files = runtimeFilesSentence(e.message);
  if (files) return files;
  const vm = vmFailureSentence(e.message);
  if (vm) return vm;
  // The helper's "sandbox 'x' is not running (Connection refused (os error 61))":
  // its own socket did not answer. The OS error stays in the details.
  const refused = e.message.match(/sandbox '([^']+)' is not running \(/);
  if (refused) return `${refused[1]} is not running or stopped answering. Try again in a moment.`;
  const m = e.message.toLowerCase();
  if (/permission denied|operation not permitted|^unauthorized:|eacces/.test(m)) {
    return "Permission denied. Check that Nanosandbox may use this file or folder.";
  }
  if (/^timed out:|^timeout:|timed out/.test(m)) return "The runtime did not answer in time. Try again.";
  // An internal crash in the runtime ("task 8 panicked with message …"): the
  // raw text stays in the notification history, not in the sentence.
  if (/panicked (with message|at)/.test(m)) return "The runtime hit an internal error. The details are in the notification history.";
  if (e.code === "RuntimeUnavailable" || /^connect failed:|^transport:/.test(m)) {
    return unavailableSentence(currentRuntimeState(), e.message);
  }
  if (e.code === "RuntimeIncompatible") return "The runtime is incompatible with this app. Update Nanosandbox.";
  if (e.code === "NotFound" || m.startsWith("not_found:")) {
    return plainMessage(e.message) || "It no longer exists. It may have been removed outside the app.";
  }
  if (e.code === "Unsupported") return plainMessage(e.message) || "This runtime does not support it. Update Nanosandbox.";
  return plainMessage(e.message) || "Something went wrong.";
}

/**
 * `err` in plain words. `doing` titles it when nothing more specific
 * matches: "Could not remove pgdata".
 */
export function humanError(err: unknown, doing: string): HumanError {
  const e = toApiError(err);
  const raw = `${e.code}: ${e.message}`;
  const known = admission(e.message);
  if (known) return { ...known, raw };
  const files = runtimeFilesSentence(e.message);
  if (files) return { title: doing, detail: files, action: runtimeFilesAction(), raw };
  return { title: doing, detail: sentence(e), raw };
}

/**
 * `err` as one line for a place that shows it inline (a dialog or sheet, a
 * page state, a failed start-up step, the terminal): the plain sentence,
 * led by the specific title for a runtime refusal ("Not enough disk space
 * to start a sandbox. 785 MB free, 2 GB needed."). Never the raw code.
 */
export function errorText(err: unknown): string {
  const e = toApiError(err);
  const known = admission(e.message);
  return known ? `${known.title}. ${known.detail}` : sentence(e);
}

/** A runtime-written failure line (a start-up step's detail, a stream error) in plain words. */
export function plainFailure(text: string): string {
  return errorText({ code: "Internal", message: text });
}

/** `notify` a caught error, plainly worded; `extra` adds an action (Retry) when the error has none. */
export function notifyError(doing: string, err: unknown, extra: { action?: NoticeAction; source?: string } = {}): Notice {
  const h = humanError(err, doing);
  return notify({ tone: "error", title: h.title, detail: h.detail, action: h.action ?? extra.action, source: extra.source, raw: h.raw });
}
