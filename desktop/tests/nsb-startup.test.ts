import { afterEach, describe, expect, it, vi } from "vitest";
import type { LaunchChecks } from "../src/ipc/bindings/LaunchChecks";
import type { LaunchStep } from "../src/ipc/bindings/LaunchStep";
import { READY_HOLD_MS, SHOW_AFTER_MS, offersRepair, shouldShow, showsAtOnce, startupSubtitle, startupTitle } from "../src/startup-screen";
import "../src/components/nsb-startup";
import { NsbShell } from "../src/components/nsb-shell";
import { noticeStore } from "../src/notices";

const IDS: [string, string][] = [
  ["host", "Check this computer"],
  ["install", "Install the runtime"],
  ["files", "Check runtime files"],
  ["start", "Start the runtime"],
  ["data", "Check your data"]
];

function step(i: number, over: Partial<LaunchStep> = {}): LaunchStep {
  const [id, label] = IDS[i];
  return { id, label, status: "pending", detail: "", fix: null, command: null, repair: false, progress: null, ...over };
}

function checks(over: Partial<LaunchChecks> = {}): LaunchChecks {
  return {
    reason: "launch",
    phase: "running",
    version: "0.4.0",
    previous_version: null,
    running_sandboxes: 0,
    platform: "macOS 15.2 · arm64",
    steps: IDS.map((_, i) => step(i)),
    log: [],
    can_repair: true,
    ...over
  };
}

const failed = (): LaunchChecks =>
  checks({
    phase: "failed",
    platform: "Linux 6.8.0 · x86_64",
    steps: [
      step(0, {
        status: "failed",
        detail: "You cannot read and write /dev/kvm, so sandboxes cannot start.",
        fix: "Add yourself to the kvm group with this command, then log out and back in.",
        command: "sudo usermod -aG kvm $USER"
      }),
      ...[1, 2, 3, 4].map((i) => step(i, { status: "skipped", detail: "Waiting for the step above" }))
    ],
    log: ["  0.1 s  Check this computer failed: You cannot read and write /dev/kvm, so sandboxes cannot start."]
  });

afterEach(() => {
  document.body.innerHTML = "";
  vi.useRealTimers();
});

describe("startup-screen", () => {
  it("names the launch in the title and subtitle", () => {
    expect(startupTitle(checks({ reason: "first_launch" }))).toBe("Setting up Nanosandbox");
    expect(startupSubtitle(checks({ reason: "first_launch" }))).toBe("Runtime 0.4.0 · first launch");
    const update = checks({ reason: "update", previous_version: "0.3.2", running_sandboxes: 2 });
    expect(startupTitle(update)).toBe("Updating Nanosandbox");
    expect(startupSubtitle(update)).toBe("Runtime 0.3.2 → 0.4.0 · 2 sandboxes keep running");
    expect(startupSubtitle({ ...update, running_sandboxes: 1 })).toBe("Runtime 0.3.2 → 0.4.0 · 1 sandbox keeps running");
    expect(startupSubtitle({ ...update, running_sandboxes: 0 })).toBe("Runtime 0.3.2 → 0.4.0");
    expect(startupTitle(failed())).toBe("Nanosandbox can't start yet");
    expect(startupSubtitle(failed())).toBe("Runtime 0.4.0 · Linux 6.8.0 · x86_64");
    expect(startupTitle(checks({ phase: "ready" }))).toBe("Ready");
    expect(startupTitle(checks())).toBe("Starting Nanosandbox");
  });

  it("shows at once for an install or a failure, else only when still running after a second", () => {
    expect(shouldShow(null, 5000)).toBe(false);
    expect(showsAtOnce(checks())).toBe(false);
    expect(shouldShow(checks(), 0)).toBe(false);
    expect(shouldShow(checks(), SHOW_AFTER_MS)).toBe(true);
    expect(shouldShow(checks({ phase: "ready" }), SHOW_AFTER_MS * 5)).toBe(false);
    expect(shouldShow(checks({ reason: "first_launch" }), 0)).toBe(true);
    expect(shouldShow(checks({ reason: "update" }), 0)).toBe(true);
    expect(shouldShow(failed(), 0)).toBe(true);
  });

  it("offers Repair only for a failed step the bundled runtime fixes", () => {
    expect(offersRepair(failed())).toBe(false);
    const broken = checks({ phase: "failed", steps: [step(0, { status: "done" }), step(1, { status: "done" }), step(2, { status: "failed", repair: true })] });
    expect(offersRepair(broken)).toBe(true);
    expect(offersRepair({ ...broken, can_repair: false })).toBe(false);
  });
});

async function mount(c: LaunchChecks) {
  const el = document.createElement("nsb-startup");
  el.checks = c;
  document.body.append(el);
  await el.updateComplete;
  return el;
}

function buttons(el: HTMLElement): HTMLElement[] {
  return [...(el.shadowRoot?.querySelectorAll<HTMLElement>(".foot nsb-button") ?? [])];
}

describe("nsb-startup", () => {
  it("draws a first launch: five kit steps, the install's bar, only Show details", async () => {
    const c = checks({
      reason: "first_launch",
      steps: [
        step(0, { status: "done", detail: "macOS 15.2 · arm64 · Hypervisor.framework available" }),
        step(1, { status: "running", detail: "Copying files · 40 MB of 92 MB", progress: { done_bytes: 40, total_bytes: 92 } }),
        step(2),
        step(3),
        step(4)
      ]
    });
    const el = await mount(c);
    const root = el.shadowRoot!;
    expect(root.querySelector("h1")?.textContent).toBe("Setting up Nanosandbox");
    expect(root.querySelector(".sub")?.textContent).toBe("Runtime 0.4.0 · first launch");
    const steps = [...root.querySelectorAll("nsb-step")];
    expect(steps.map((s) => s.getAttribute("status"))).toEqual(["done", "running", "pending", "pending", "pending"]);
    expect(steps[1].value).toBe(40);
    expect(steps[1].max).toBe(92);
    expect(steps[0].value).toBeUndefined();
    expect(buttons(el).map((b) => b.textContent?.trim())).toEqual(["Show details"]);
    expect(root.querySelector(".cmd")).toBeNull();
  });

  it("draws a failure: the reason, the fix, the command with Copy, the later steps waiting", async () => {
    const el = await mount(failed());
    const root = el.shadowRoot!;
    expect(root.querySelector("h1")?.textContent).toBe("Nanosandbox can't start yet");
    const first = root.querySelector("nsb-step")!;
    expect(first.getAttribute("status")).toBe("failed");
    expect(first.querySelector(".fix")?.textContent).toContain("log out and back in");
    expect(first.querySelector(".cmd code")?.textContent).toBe("sudo usermod -aG kvm $USER");
    expect(first.querySelector(".cmd nsb-button")?.textContent?.trim()).toBe("Copy");
    const rest = [...root.querySelectorAll("nsb-step")].slice(1);
    expect(rest.every((s) => s.getAttribute("status") === "skipped" && s.detail === "Waiting for the step above")).toBe(true);
    expect(buttons(el).map((b) => b.textContent?.trim())).toEqual(["Check again", "Quit", "Show details"]);
    expect(buttons(el)[0].getAttribute("variant")).toBe("filled");
  });

  it("asks the shell to check again, repair or quit", async () => {
    const c = failed();
    c.steps[0] = step(0, { status: "failed", repair: true, detail: "The runtime files are incomplete." });
    const el = await mount(c);
    const seen: string[] = [];
    for (const name of ["nsb-startup-retry", "nsb-startup-repair", "nsb-startup-quit"]) el.addEventListener(name, () => seen.push(name));
    const [again, repair, quit] = buttons(el);
    expect(repair.textContent?.trim()).toBe("Repair installation");
    again.click();
    repair.click();
    quit.click();
    expect(seen).toEqual(["nsb-startup-retry", "nsb-startup-repair", "nsb-startup-quit"]);
  });

  it("copies the command and says so", async () => {
    const writeText = vi.fn(async () => undefined);
    Object.defineProperty(navigator, "clipboard", { value: { writeText }, configurable: true });
    const el = await mount(failed());
    el.shadowRoot!.querySelector<HTMLElement>(".cmd nsb-button")!.click();
    await Promise.resolve();
    await Promise.resolve();
    expect(writeText).toHaveBeenCalledWith("sudo usermod -aG kvm $USER");
    expect(noticeStore.items.some((n) => n.title === "Command copied")).toBe(true);
  });

  it("Show details opens the log of what was done", async () => {
    const el = await mount(failed());
    expect(el.shadowRoot!.querySelector("pre")).toBeNull();
    buttons(el).at(-1)!.click();
    await el.updateComplete;
    const log = el.shadowRoot!.querySelector("pre")!;
    expect(log.getAttribute("role")).toBe("log");
    expect(log.textContent).toContain("Check this computer failed");
    expect(buttons(el).at(-1)!.textContent?.trim()).toBe("Hide details");
  });
});

describe("the shell shows the startup screen", () => {
  it("never for a launch that is ready within a second", () => {
    vi.useFakeTimers();
    const shell = new NsbShell();
    shell.applyStartup(checks());
    expect(shell.startupOpen).toBe(false);
    vi.advanceTimersByTime(SHOW_AFTER_MS / 2);
    shell.applyStartup(checks({ phase: "ready" }));
    vi.advanceTimersByTime(SHOW_AFTER_MS * 3);
    expect(shell.startupOpen).toBe(false);
  });

  it("after a second for a launch still running, then Ready and away", () => {
    vi.useFakeTimers();
    const shell = new NsbShell();
    shell.applyStartup(checks());
    vi.advanceTimersByTime(SHOW_AFTER_MS);
    expect(shell.startupOpen).toBe(true);
    shell.applyStartup(checks({ phase: "ready" }));
    expect(shell.startupLeaving).toBe(true);
    expect(shell.startupOpen).toBe(true);
    vi.advanceTimersByTime(READY_HOLD_MS);
    expect(shell.startupOpen).toBe(false);
    expect(shell.startupLeaving).toBe(false);
  });

  it("at once for a first launch and for a failure; Check again keeps it up", () => {
    vi.useFakeTimers();
    const first = new NsbShell();
    first.applyStartup(checks({ reason: "first_launch" }));
    expect(first.startupOpen).toBe(true);
    const shell = new NsbShell();
    shell.applyStartup(failed());
    expect(shell.startupOpen).toBe(true);
    shell.applyStartup(checks({ phase: "running" }));
    vi.advanceTimersByTime(SHOW_AFTER_MS * 2);
    expect(shell.startupOpen).toBe(true);
    expect(shell.startupLeaving).toBe(false);
  });
});
