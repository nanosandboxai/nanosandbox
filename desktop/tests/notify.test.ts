// One place for notifications (sketch toast-variants.html, variant A):
// notify() → the shell's toaster (max 3, "+N more", auto-hide, pause, actions)
// and the bell's history; background notices from the core; plain-language
// errors (errors.ts) and the guards that keep page toasts and raw codes out.
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { NsbToast } from "@nanosandbox/ui/toast";

const ipc = vi.hoisted(() => ({
  startup: [] as string[],
  onNotice: null as ((text: string) => void) | null
}));

vi.mock("../src/ipc/client", async (importOriginal) => ({
  ...(await importOriginal<typeof import("../src/ipc/client")>()),
  onNotice: async (cb: (text: string) => void) => {
    ipc.onNotice = cb;
    return () => (ipc.onNotice = null);
  },
  startupNotices: async () => ipc.startup
}));

const { NOTIFY_MS, OPEN_BELL_EVENT, needsUser, noticeHeading, noticeStore, notify } = await import("../src/notices");
type NotifyOptions = import("../src/notices").NotifyOptions;
const { COPIED_MS, MAX_TOASTS, NsbAppToaster, errorDetails } = await import("../src/components/nsb-app-toaster");
const { OPEN_SETTINGS_EVENT, errorText, humanError, mib, notifyError, plainFailure, plainMessage } = await import("../src/errors");

const DISK = "invalid_state: host disk too full (785 MiB free, need at least 2048 MiB); free disk space";

async function mountToaster(): Promise<InstanceType<typeof NsbAppToaster>> {
  const el = document.createElement("nsb-app-toaster");
  document.body.append(el);
  await el.updateComplete;
  return el;
}

function toasts(el: HTMLElement): NsbToast[] {
  return [...(el.querySelectorAll<NsbToast>("nsb-toast") ?? [])];
}

async function settle(el: InstanceType<typeof NsbAppToaster>): Promise<void> {
  await el.updateComplete;
  await Promise.all(toasts(el).map((t) => t.updateComplete));
}

function shown(el: HTMLElement): string[] {
  return toasts(el).map((t) => t.heading);
}

describe("notify and the bell history", () => {
  beforeEach(() => noticeStore.reset());

  it("keeps every notification, newest first, and counts unread", () => {
    notify({ tone: "success", title: "Volume pgdata created" });
    notify({ tone: "error", title: "Could not remove cache", detail: "It is in use." });
    expect(noticeStore.items.map((n) => [n.tone, n.title])).toEqual([
      ["error", "Could not remove cache"],
      ["success", "Volume pgdata created"]
    ]);
    expect(noticeStore.unread).toBe(2);
    noticeStore.markRead();
    expect(noticeStore.unread).toBe(0);
  });

  it("dismisses one notice or clears them all, telling the bell", () => {
    const changes: (number | null)[] = [];
    noticeStore.subscribe((n) => changes.push(n?.id ?? null));
    const a = notify({ tone: "success", title: "Killed", subject: "goose-e612fa68" });
    const b = notify({ tone: "warning", title: "Leftover clones found" });
    noticeStore.dismiss(a.id);
    noticeStore.dismiss(a.id); // already gone: no change
    expect(noticeStore.items.map((n) => n.id)).toEqual([b.id]);
    noticeStore.clear();
    noticeStore.clear(); // already empty: no change
    expect([noticeStore.items, noticeStore.unread]).toEqual([[], 0]);
    expect(changes).toEqual([a.id, b.id, null, null]);
  });

  it("words a heading with its subject and knows which notices wait on the user", () => {
    expect(noticeHeading({ tone: "info", title: "Sign-in link detected", subject: "gemini" })).toBe("Sign-in link detected · gemini");
    expect(noticeHeading({ tone: "info", title: "Startup cleanup done" })).toBe("Startup cleanup done");
    const run = () => undefined;
    expect(
      [
        { tone: "success", title: "a" },
        { tone: "info", title: "b", action: { label: "Open", run } },
        { tone: "warning", title: "c" },
        { tone: "error", title: "d" }
      ].map((o) => needsUser(o as NotifyOptions))
    ).toEqual([false, true, true, true]);
  });

  it("takes the core's background notices as info, once per text", async () => {
    ipc.startup = ["Cleaned up 1 leftover project clone"];
    await noticeStore.start();
    ipc.onNotice?.("Cleaned up 1 leftover project clone");
    ipc.onNotice?.("Another notice");
    expect(noticeStore.items.map((n) => [n.tone, n.title, n.source])).toEqual([
      ["info", "Another notice", "core"],
      ["info", "Cleaned up 1 leftover project clone", "core"]
    ]);
    ipc.startup = [];
  });
});

describe("the toaster", () => {
  beforeEach(() => {
    noticeStore.reset();
    vi.useFakeTimers();
  });
  afterEach(() => {
    document.body.replaceChildren();
    vi.useRealTimers();
  });

  it("stacks newest at the bottom with tone, title, detail and role", async () => {
    const el = await mountToaster();
    notify({ tone: "success", title: "Volume pgdata created", detail: "Managed by Nanosandbox" });
    notify({ tone: "error", title: "Not enough disk space to start a sandbox", detail: "785 MB free, 2 GB needed." });
    await settle(el);
    expect(shown(el)).toEqual(["Volume pgdata created", "Not enough disk space to start a sandbox"]);
    const [ok, err] = toasts(el);
    expect(ok.tone).toBe("success");
    expect(err.message).toBe("785 MB free, 2 GB needed.");
    expect(ok.shadowRoot?.querySelector(".toast")?.getAttribute("role")).toBe("status");
    expect(err.shadowRoot?.querySelector(".toast")?.getAttribute("role")).toBe("alert");
    // The stack is the one labelled region, bottom right above the status bar.
    expect(el.querySelector("nsb-toaster")?.getAttribute("aria-label")).toBe("Notifications");
  });

  it("hides success and info after 4 s; warnings and errors stay", async () => {
    const el = await mountToaster();
    notify({ tone: "info", title: "Theme: light" });
    notify({ tone: "warning", title: "Drag-and-drop unavailable" });
    notify({ tone: "error", title: "Could not remove cache" });
    await settle(el);
    expect(toasts(el)[1].classList.contains("warning")).toBe(true);
    // The kit's own warning tone (amber bar, triangle), not info restyled.
    expect(toasts(el)[1].tone).toBe("warning");
    expect(toasts(el)[1].getAttribute("style") ?? "").toBe("");
    await vi.advanceTimersByTimeAsync(NOTIFY_MS - 10);
    expect(shown(el)).toHaveLength(3);
    await vi.advanceTimersByTimeAsync(500);
    await settle(el);
    expect(shown(el)).toEqual(["Drag-and-drop unavailable", "Could not remove cache"]);
    await vi.advanceTimersByTimeAsync(60_000);
    await settle(el);
    expect(shown(el)).toHaveLength(2);
  });

  it("an error toast copies its raw details and says Copied for a moment", async () => {
    const writes: string[] = [];
    const clipboard = { writeText: vi.fn(async (t: string) => void writes.push(t)) };
    Object.defineProperty(navigator, "clipboard", { value: clipboard, configurable: true });
    const el = await mountToaster();
    notifyError("Could not remove pgdata", { code: "Conflict", message: "invalid_state: volume 'pgdata' is in use" });
    notify({ tone: "success", title: "Volume made" });
    notify({ tone: "warning", title: "Drag-and-drop unavailable" });
    await settle(el);
    const copy = (t: NsbToast) => t.querySelector<HTMLElement>("nsb-button.copy");
    // Only errors have it.
    expect(toasts(el).map((t) => copy(t) !== null)).toEqual([true, false, false]);
    const button = copy(toasts(el)[0]);
    expect(button?.textContent?.trim()).toBe("Copy details");
    button?.click();
    await vi.advanceTimersByTimeAsync(0);
    await settle(el);
    expect(writes).toEqual(["Conflict: invalid_state: volume 'pgdata' is in use"]);
    expect(copy(toasts(el)[0])?.textContent?.trim()).toBe("Copied");
    // The toast stays (an error stays until dismissed); the label comes back.
    await vi.advanceTimersByTimeAsync(COPIED_MS);
    await settle(el);
    expect(shown(el)[0]).toBe("Could not remove pgdata");
    expect(copy(toasts(el)[0])?.textContent?.trim()).toBe("Copy details");
    // A refused clipboard says so on the button.
    clipboard.writeText.mockRejectedValueOnce(new Error("denied"));
    const warn = vi.spyOn(console, "warn").mockImplementation(() => undefined);
    copy(toasts(el)[0])?.click();
    await vi.advanceTimersByTimeAsync(0);
    await settle(el);
    expect(copy(toasts(el)[0])?.textContent?.trim()).toBe("Could not copy");
    warn.mockRestore();
  });

  it("error details are the raw error, else the words shown", () => {
    expect(errorDetails({ id: 1, at: 0, tone: "error", title: "Could not x", detail: "Busy.", raw: "Conflict: busy" })).toBe("Conflict: busy");
    expect(errorDetails({ id: 2, at: 0, tone: "error", title: "Could not x", detail: "Busy." })).toBe("Could not x\nBusy.");
  });

  it("stops a toast's close at the stack (a modal holding it never sees it)", async () => {
    const el = await mountToaster();
    const leaked = vi.fn();
    el.addEventListener("close", leaked);
    notify({ tone: "error", title: "Gone soon" });
    await settle(el);
    toasts(el)[0].dismiss();
    await vi.advanceTimersByTimeAsync(300);
    await settle(el);
    expect(shown(el)).toEqual([]);
    expect(leaked).not.toHaveBeenCalled();
  });

  it("pauses the timer while hovered", async () => {
    const el = await mountToaster();
    notify({ tone: "success", title: "Saved" });
    await settle(el);
    const t = toasts(el)[0];
    await vi.advanceTimersByTimeAsync(3000);
    t.dispatchEvent(new Event("pointerenter"));
    await vi.advanceTimersByTimeAsync(10_000);
    expect(shown(el)).toEqual(["Saved"]);
    t.dispatchEvent(new Event("pointerleave"));
    await vi.advanceTimersByTimeAsync(1500);
    await settle(el);
    expect(shown(el)).toEqual([]);
  });

  it(`shows at most ${MAX_TOASTS}; "+N more" opens the bell`, async () => {
    const el = await mountToaster();
    for (const n of [1, 2, 3, 4, 5]) notify({ tone: "error", title: `Failure ${n}` });
    await settle(el);
    expect(shown(el)).toEqual(["Failure 3", "Failure 4", "Failure 5"]);
    const more = el.querySelector<HTMLElement>(".more");
    expect(more?.textContent?.trim()).toBe("+2 more");
    const opened = vi.fn();
    window.addEventListener(OPEN_BELL_EVENT, opened);
    more?.click();
    expect(opened).toHaveBeenCalledOnce();
    window.removeEventListener(OPEN_BELL_EVENT, opened);
    // Dismissing one brings an older one back.
    toasts(el)[2].dismiss();
    await vi.advanceTimersByTimeAsync(300);
    await settle(el);
    expect(shown(el)).toEqual(["Failure 2", "Failure 3", "Failure 4"]);
    // A success pushed out of view is dropped (the bell keeps it).
    noticeStore.reset();
    const fresh = await mountToaster();
    notify({ tone: "success", title: "Old success" });
    for (const n of [1, 2, 3]) notify({ tone: "error", title: `E${n}` });
    await settle(fresh);
    expect(fresh.querySelector(".more")).toBeNull();
  });

  it("runs an action, then dismisses; a toast with an action stays", async () => {
    const el = await mountToaster();
    const run = vi.fn();
    notify({ tone: "info", title: "Sign-in link detected", detail: "https://x.test", action: { label: "Open in browser", run } });
    await settle(el);
    await vi.advanceTimersByTimeAsync(NOTIFY_MS * 3);
    expect(shown(el)).toEqual(["Sign-in link detected"]);
    const button = toasts(el)[0].querySelector<HTMLElement>('nsb-button[slot="action"]');
    expect(button?.textContent).toBe("Open in browser");
    button?.click();
    expect(run).toHaveBeenCalledOnce();
    await vi.advanceTimersByTimeAsync(300);
    await settle(el);
    expect(shown(el)).toEqual([]);
    expect(noticeStore.items[0].title).toBe("Sign-in link detected");
  });

  it("puts the subject in the toast's heading and a link as its message", async () => {
    const el = await mountToaster();
    notify({ tone: "info", title: "Sign-in link detected", subject: "gemini", link: "https://x.test/auth", action: { label: "Open in browser", run: vi.fn() } });
    await settle(el);
    expect(shown(el)).toEqual(["Sign-in link detected · gemini"]);
    expect(toasts(el)[0].message).toBe("https://x.test/auth");
  });

  it("words a disk-full refusal plainly, with Open storage", async () => {
    const el = await mountToaster();
    const opened: string[] = [];
    const onOpen = (e: Event) => e instanceof CustomEvent && opened.push(String(e.detail));
    window.addEventListener(OPEN_SETTINGS_EVENT, onOpen);
    notifyError("Could not start claude-3cf3", { code: "Conflict", message: DISK });
    await settle(el);
    const t = toasts(el)[0];
    expect(t.heading).toBe("Not enough disk space to start a sandbox");
    expect(t.message).toBe("785 MB free, 2 GB needed.");
    t.querySelector<HTMLElement>('nsb-button[slot="action"]')?.click();
    expect(opened).toEqual(["storage"]);
    window.removeEventListener(OPEN_SETTINGS_EVENT, onOpen);
    // The bell keeps the raw code and message.
    expect(noticeStore.items[0].raw).toBe(`Conflict: ${DISK}`);
    // Nothing rendered carries a raw `snake_case:` prefix.
    const rendered = toasts(el).map((x) => `${x.heading} ${x.message} ${x.textContent}`).join(" ");
    expect(rendered).not.toMatch(/\b[a-z]+_[a-z_]+:/);
  });
});

describe("a start the VM ended", () => {
  it("says_why_in_plain_words", () => {
    // The supervisor's recorded failure, as the host quotes it.
    expect(
      plainFailure(
        "Supervisor did not start: sandbox failed to start: the VM exited (code 1) before its guest agent answered: Couldn't find or load libkrunfw.5.dylib; internal-boot-vm: configure_and_start_vm failed: krun_start_enter failed with code -2"
      )
    ).toBe("The VM could not start: libkrunfw.5.dylib could not be loaded.");
    expect(plainFailure("sandbox failed to start: the VM exited before its guest agent answered")).toBe("The VM stopped before the sandbox was ready.");
    expect(
      plainFailure(
        "sandbox failed to start: the sandbox's disk is damaged: give it a new one with `nanosb restart --new-disk <sandbox>` (installed packages are lost) (the VM exited (code 125) before its guest agent answered: [x ERROR init_or_kernel] EXT4-fs error (device vdc): ext4_lookup:1821: inode #2: deleted inode referenced)"
      )
    ).toBe("Its disk is damaged. Recreate gives it a new one; conversations and sign-ins stay, installed packages are lost. Where Recreate is not offered, run nanosb restart --new-disk with its name.");
    expect(
      plainFailure(
        "sandbox failed to start: VM boot failed: writable disk: the disk image of the root is another one than the sandbox's disk was made over (/a/root.img): put that one back, or a copy of it, or give the sandbox a new disk with `nanosb restart --new-disk <sandbox>`"
      )
    ).toBe("The disk image it was made from has changed. Put the old one or a copy of it back, or run nanosb restart --new-disk with its name: conversations and sign-ins stay, and its old disk with the installed packages is kept in its folder.");
    expect(
      plainFailure("sandbox failed to start: VM boot failed: writable disk: the size that the sandbox's disk says it has is not believed: it was made with 256 MB, and the file system on it says 512 MB, so that was changed inside the sandbox.")
    ).toBe("Its disk says that it is larger than it was made, which something in the sandbox may have changed. A larger disk limit lets it start; Recreate gives it a new disk and keeps the old one in its folder.");
    expect(plainFailure("the VM exited (code 137): killed")).toBe("The VM stopped (exit code 137).");
    expect(plainFailure("sandbox failed to start: its supervisor exited (see supervisor.log)")).toBe("The sandbox stopped while it was starting.");
  });
});

describe("a kill whose save failed", () => {
  it("says_why_and_where_in_the_message", () => {
    noticeStore.reset();
    notifyError("Could not kill the pane", {
      code: "Conflict",
      message: "web is stopped, but its project work could not be saved: its branch nanosb/a was deleted in the sandbox. Its pane and its clone (/clones/a) were kept. Kill it again to try once more."
    });
    expect(noticeStore.items[0].detail).toMatch(/was deleted in the sandbox.*\/clones\/a.*Kill it again/);
  });
});

describe("plain-language errors", () => {
  const cases: [string, { code: string; message: string }, { title: string; detail: string; action?: string }][] = [
    ["disk full", { code: "Conflict", message: DISK }, { title: "Not enough disk space to start a sandbox", detail: "785 MB free, 2 GB needed.", action: "Open storage" }],
    [
      "vm cap",
      { code: "Conflict", message: "invalid_state: sandbox VM cap reached (4/4 running); free a sandbox or raise NANOSB_MAX_VMS" },
      { title: "Too many sandboxes running", detail: "4 of 4 allowed are running. Stop one and try again." }
    ],
    [
      "memory",
      { code: "Conflict", message: "invalid_state: host memory budget exceeded (need 4096 MiB, 1536 MiB available); free memory" },
      { title: "Not enough memory to start a sandbox", detail: "4 GB needed, 1.5 GB available." }
    ],
    ["not found", { code: "NotFound", message: "not_found: sandbox 'web' not found" }, { title: "Could not stop web", detail: "Sandbox 'web' not found." }],
    [
      "conflict",
      { code: "Conflict", message: "invalid_state: volume 'cache' is mounted by running sandbox(es): web" },
      { title: "Could not stop web", detail: "Volume 'cache' is mounted by running sandbox(es): web." }
    ],
    [
      "no runtime",
      { code: "RuntimeUnavailable", message: "connect failed: /tmp/nanosb.sock: No such file" },
      { title: "Could not stop web", detail: "The runtime could not be reached. It restarts by itself — try again in a moment." }
    ],
    ["timeout", { code: "RuntimeUnavailable", message: "timed out: stop web" }, { title: "Could not stop web", detail: "The runtime did not answer in time. Try again." }],
    [
      "permission",
      { code: "Internal", message: "io error: Permission denied (os error 13)" },
      { title: "Could not stop web", detail: "Permission denied. Check that Nanosandbox may use this file or folder." }
    ],
    ["plain text", { code: "Internal", message: "something broke" }, { title: "Could not stop web", detail: "Something broke." }],
    [
      "runtime crash",
      {
        code: "Internal",
        message: "Pull 'ghcr.io/nanosandboxai/nanosandbox/claude:latest' failed: pull task: task 8 panicked with message \"Attempted to create a NULL object.\""
      },
      { title: "Could not stop web", detail: "The runtime hit an internal error. The details are in the notification history." }
    ]
  ];

  it.each(cases)("maps %s", (_name, err, want) => {
    const h = humanError(err, "Could not stop web");
    expect({ title: h.title, detail: h.detail, action: h.action?.label }).toEqual({ ...want, action: want.action });
    expect(h.raw).toBe(`${err.code}: ${err.message}`);
    expect(`${h.title} ${h.detail}`).not.toMatch(/\b[a-z]+_[a-z_]+:/);
  });

  it("a_create_that_misses_a_runtime_file_says_which_and_how_to_fix_it", async () => {
    const { setCurrentCanRepair } = await import("../src/runtime-state");
    const raw =
      "Interactive mode needs the exec agent: exec agent not found at /Users/me/Library/Application Support/nsb/guest-bin/exec-agent; build it with:\n  cd guest/crates/exec-agent && cargo build\n  then copy it to /Users/me/Library/Application Support/nsb/guest-bin";
    const err = { code: "Internal", message: raw };
    setCurrentCanRepair(false);
    let h = humanError(err, "Could not start claude-4ed436ca");
    expect(h.title).toBe("Could not start claude-4ed436ca");
    expect(h.detail).toBe("The runtime files are incomplete: exec-agent is missing from /Users/me/Library/Application Support/nsb/guest-bin.");
    expect(h.action?.label).toBe("Open runtime settings");
    // The raw text stays for the bell and Copy details.
    expect(h.raw).toBe(`Internal: ${raw}`);
    let opened: unknown = null;
    const onOpen = (e: Event) => (opened = (e as CustomEvent).detail);
    window.addEventListener(OPEN_SETTINGS_EVENT, onOpen);
    h.action?.run();
    window.removeEventListener(OPEN_SETTINGS_EVENT, onOpen);
    expect(opened).toBe("storage");
    // With a bundled runtime: Repair installation (the shell confirms it).
    setCurrentCanRepair(true);
    h = humanError(err, "Could not start claude-4ed436ca");
    expect(h.action?.label).toBe("Repair installation");
    let asked: unknown = null;
    const onAction = (e: Event) => (asked = (e as CustomEvent).detail);
    window.addEventListener("nsb-runtime-action", onAction);
    h.action?.run();
    window.removeEventListener("nsb-runtime-action", onAction);
    expect(asked).toBe("repair");
    setCurrentCanRepair(false);
    // Inline (the failed start-up step): the same sentence, never "could not be reached".
    expect(plainFailure(raw)).toBe("The runtime files are incomplete: exec-agent is missing from /Users/me/Library/Application Support/nsb/guest-bin.");
    expect(plainFailure("Supervisor did not start: libkrunfw.5.dylib not found in ~/.nanosandbox/libs/")).toBe(
      "The runtime files are incomplete: libkrunfw is missing."
    );
    expect(plainFailure("network: gvproxy binary not found")).toBe("The runtime files are incomplete: gvproxy is missing.");
  });

  it("a_vm_that_cannot_load_libkrunfw_says_so_and_offers_the_fix", async () => {
    const { setCurrentCanRepair } = await import("../src/runtime-state");
    setCurrentCanRepair(true);
    const raw = "Supervisor did not start: the VM exited (code 1): Couldn't find or load libkrunfw.5.dylib; internal-boot-vm: configure_and_start_vm failed: krun_start_enter failed with code -2";
    const h = humanError({ code: "Internal", message: raw }, "Could not start claude-1");
    expect(h.detail).toBe("The VM could not start: libkrunfw.5.dylib could not be loaded.");
    expect(h.action?.label).toBe("Repair installation");
    // libkrun's ENOENT alone, with no line naming the file.
    expect(plainFailure("internal-boot-vm: configure_and_start_vm failed: krun_start_enter failed with code -2")).toBe(
      "The VM could not start: a runtime file it loads is missing."
    );
    setCurrentCanRepair(false);
  });

  it("a_missing_runtime_program_says_so_with_its_path", () => {
    const raw =
      "The runtime program is missing (/repo/target/release/nanosb-runtime). Repair the installation or restart the app.\nFailed to spawn supervisor: No such file or directory (os error 2)";
    const h = humanError({ code: "Internal", message: raw }, "Could not start claude-1");
    expect(h.detail).toBe("The runtime program is missing (/repo/target/release/nanosb-runtime). Repair the installation or restart the app.");
    expect(h.action?.label).toBe("Open runtime settings");
    expect(h.raw).toContain("os error 2");
    // The host's bare text (no path).
    expect(plainFailure("Failed to spawn supervisor: No such file or directory (os error 2)")).toBe(
      "The runtime program is missing. Repair the installation or restart the app."
    );
  });

  it("a_sandbox_that_is_not_running_is_not_a_runtime_outage", () => {
    const h = humanError({ code: "Conflict", message: "claude-4ed436ca is not running: its terminal opens only while it runs" }, "Could not open the terminal");
    expect(h.detail).toBe("claude-4ed436ca is not running: its terminal opens only while it runs.");
    expect(h.detail).not.toContain("could not be reached");
  });

  it("a_sandbox_socket_that_refused_is_said_plainly_never_with_its_code", () => {
    const err = { code: "Conflict", message: "invalid_state: sandbox 'claude-2cc52af2' is not running (Connection refused (os error 61))" };
    const h = humanError(err, "Could not recreate claude-2cc52af2");
    expect(h.detail).toBe("claude-2cc52af2 is not running or stopped answering. Try again in a moment.");
    expect(errorText(err)).toBe(h.detail);
    expect(h.detail).not.toMatch(/Conflict|invalid_state|os error/);
    // The raw text stays for Copy details and the bell.
    expect(h.raw).toBe("Conflict: invalid_state: sandbox 'claude-2cc52af2' is not running (Connection refused (os error 61))");
  });

  it("formats MiB and strips stacked prefixes", () => {
    expect([mib(785), mib(1024), mib(2048), mib(1536)]).toEqual(["785 MB", "1 GB", "2 GB", "1.5 GB"]);
    expect(plainMessage("unexpected response: invalid_state: busy")).toBe("Busy.");
    expect(plainMessage("Already done!")).toBe("Already done!");
    // Inline (dialogs, page states, a failed start-up step): one line, the refusal's title first.
    expect(errorText({ code: "Conflict", message: DISK })).toBe("Not enough disk space to start a sandbox. 785 MB free, 2 GB needed.");
    expect(plainFailure("timed out: boot")).toBe("The runtime did not answer in time. Try again.");
    // A file or key name keeps its case.
    expect(plainMessage("invalid_state: settings.json is read-only")).toBe("settings.json is read-only.");
  });
});

/**
 * Places a component may still show an error's own `.message` (or hand core
 * text to `notifyText`), each with its reason. Everything else goes through
 * `errorText` / `humanError` / `notifyError` (errors.ts).
 */
const RAW_MESSAGE_ALLOWED: Record<string, string> = {
  "nsb-shell.ts|this.error.message": "the runtime banner: the app's own start-up error (paths on further lines), summary + Details disclosure",
  "nsb-volumes.ts|err.message.startsWith(OLD_HELPER_PREFIX)": "a test on the text, not shown",
  "nsb-editor-view.ts|e.message.includes(CHANGED)": "a test on the text (a save's Conflict vs Start the sandbox), not shown",
  "nsb-volumes.ts|`${err.code}: ${err.message}`": "the raw code + message, only in the banner's Details disclosure",
  "nsb-volumes.ts|old ? err.message": "the old-helper warning is the app's own sentence (OLD_HELPER_PREFIX)",
  "nsb-new-agent.ts|e.message : `Preview": "a Conflict here is the app's own sentence (Can't be expressed as a single /add line)",
  "nsb-new-agent.ts|e.code === \"Conflict\" ? e.message": "project_status's Conflict is the Project field's own message (home folder, a sandbox's clone, unreadable), shown under the field",
  "nsb-workspace.ts|notifyText(res.message": "the kill teardown report is the core's human text, not an error code",
  "nsb-workspace.ts|this.confirmKill = { id, label, unsaved: e.message }": "SaveFailed is the core's own sentence: why the work was not saved and where the clone is",
  "nsb-sandboxes.ts|this.keepClone(name, drawer, e.message)": "as above, for Remove",
  "nsb-sandboxes.ts|this.loseWork(name, drawer, e.message": "UnsavedWork is the core's own sentence: what stayed on the sandbox's disk, and why",
  "nsb-workspace.ts|notifyText(o.message": "an Invalid command's message is the shared parser's human text (usage), not an error code"
};

/** `<file>:<line> <code>` for every raw error message a component shows, minus the allowlist. */
function rawMessages(sources: Record<string, string>): string[] {
  const found: string[] = [];
  const pattern = /toApiError\([^)]*\)\.message|\b(e|err|error|[a-z]+Error|[a-z.]*\.error)\.message\b|notifyText\(/;
  for (const [file, src] of Object.entries(sources)) {
    if (!file.startsWith("../src/components/")) continue;
    const name = file.split("/").pop() ?? file;
    src.split("\n").forEach((line, i) => {
      if (/^\s*(\/\/|\*|\/\*)/.test(line) || line.includes("console.") || !pattern.test(line)) return;
      if (Object.keys(RAW_MESSAGE_ALLOWED).some((k) => k.startsWith(`${name}|`) && line.includes(k.slice(name.length + 1)))) return;
      found.push(`${name}:${i + 1} ${line.trim()}`);
    });
  }
  return found;
}

const SOURCES = import.meta.glob<string>(["../src/**/*.ts", "!../src/ipc/bindings/**"], { query: "?raw", import: "default", eager: true });

describe("guards", () => {
  it("shows no raw error message in a component (plain words via errors.ts)", () => {
    expect(rawMessages(SOURCES)).toEqual([]);
    // The scan catches the forms it is for.
    const bad = ["this.error = toApiError(err).message;", "html`${f.error.message}`", "x(e.message)"].join("\n");
    expect(rawMessages({ "../src/components/x.ts": bad })).toHaveLength(3);
  });

  it("draws nsb-toast only in the shell's toaster", () => {
    const users = Object.entries(SOURCES)
      .filter(([, src]) => /<nsb-toast\b|createElement\("nsb-toast"\)|@nanosandbox\/ui\/toast/.test(src))
      .map(([f]) => f);
    expect(users).toEqual(["../src/components/nsb-app-toaster.ts"]);
  });
});
