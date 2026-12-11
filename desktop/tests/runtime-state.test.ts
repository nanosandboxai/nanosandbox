import { afterEach, describe, expect, it } from "vitest";
import { errorText, unavailableSentence } from "../src/errors";
import { isRecovery, isStarting, setCurrentRuntimeState } from "../src/runtime-state";
import { confirmFor, olderVersion, repairConfirm, restartConfirm, runtimeChip, takeManualRestart, UNKNOWN_CLIENTS } from "../src/runtime-actions";
import { outdatedMessage } from "../src/format";
import { connectionState } from "../src/components/nsb-statusbar";
import { attentionMessage } from "../src/components/shell-banner";

const unavailable = { code: "RuntimeUnavailable" as const, message: "connect failed: /tmp/helper.sock: No such file" };

describe("runtime state texts", () => {
  afterEach(() => setCurrentRuntimeState(null));

  it("says_what_the_runtime_is_doing_never_restart_the_app", () => {
    expect(unavailableSentence({ kind: "Starting" })).toBe("The runtime is starting — this takes a moment.");
    expect(unavailableSentence({ kind: "Restarting", attempt: 2 })).toBe("The runtime is restarting — this takes a moment.");
    expect(unavailableSentence({ kind: "NeedsAttention", reason: "Runtime helper exited: bind failed.", log_line: null })).toBe(
      "Runtime helper exited: bind failed."
    );
    expect(unavailableSentence({ kind: "Running" })).toBe("The runtime could not be reached. It restarts by itself — try again in a moment.");
    // The core's own "restarting" wording (a call whose wait timed out) is kept.
    expect(unavailableSentence(null, "the runtime is restarting — try again in a moment")).toBe(
      "The runtime is restarting — try again in a moment."
    );
    for (const s of [null, { kind: "Starting" as const }, { kind: "Running" as const }]) {
      expect(unavailableSentence(s, unavailable.message)).not.toMatch(/restart the app/i);
    }
  });

  it("errors_follow_the_current_state", () => {
    setCurrentRuntimeState({ kind: "Restarting", attempt: 1 });
    expect(errorText(unavailable)).toBe("The runtime is restarting — this takes a moment.");
    setCurrentRuntimeState({ kind: "Starting" });
    expect(errorText(unavailable)).toBe("The runtime is starting — this takes a moment.");
  });

  it("status_bar_labels_and_dot", () => {
    expect(runtimeChip({ kind: "Starting" }, "connecting")).toEqual({ label: "Starting", tone: "idle" });
    expect(runtimeChip({ kind: "Restarting", attempt: 3 }, "connected")).toEqual({ label: "Restarting", tone: "warn" });
    expect(runtimeChip({ kind: "NeedsAttention", reason: "x", log_line: null }, "unavailable")).toEqual({ label: "Needs attention", tone: "err" });
    expect(runtimeChip({ kind: "Running" }, "connected")).toEqual({ label: "Running", tone: "ok" });
    expect(runtimeChip({ kind: "Running" }, "incompatible")).toEqual({ label: "Incompatible", tone: "warn" });
    expect(runtimeChip(null, "unavailable")).toEqual({ label: "Unavailable", tone: "err" });
    expect(runtimeChip(null, "connecting")).toEqual({ label: "Starting", tone: "idle" });
    expect(connectionState(null, unavailable, { kind: "Restarting", attempt: 1 })).toBe("connecting");
    expect(connectionState(null, null, { kind: "NeedsAttention", reason: "x", log_line: null })).toBe("unavailable");
    expect(isStarting({ kind: "Starting" })).toBe(true);
    expect(isStarting({ kind: "Running" })).toBe(false);
  });

  it("a_recovery_is_restarting_or_attention_to_running", () => {
    expect(isRecovery({ kind: "Restarting", attempt: 1 }, { kind: "Running" })).toBe(true);
    expect(isRecovery({ kind: "NeedsAttention", reason: "x", log_line: null }, { kind: "Running" })).toBe(true);
    expect(isRecovery({ kind: "Starting" }, { kind: "Running" })).toBe(false);
    expect(isRecovery(null, { kind: "Running" })).toBe(false);
  });

  it("attention_message_adds_the_log_line_once", () => {
    expect(attentionMessage("Runtime helper exited: x.", "Error: y")).toBe("Runtime helper exited: x.\nHelper log: Error: y");
    expect(attentionMessage("Runtime helper exited: Error: y.", "Error: y")).toBe("Runtime helper exited: Error: y.");
    expect(attentionMessage("Stopped.", null)).toBe("Stopped.");
  });
});

describe("runtime controls", () => {
  it("restart_asks_only_while_sandboxes_run_and_repair_always_asks", () => {
    expect(restartConfirm(0)).toBeNull();
    const one = restartConfirm(1);
    expect(one?.heading).toBe("Restart the runtime?");
    expect(one?.body).toContain("1 sandbox is running. They keep running; their terminals and log views reconnect");
    expect(restartConfirm(3)?.body).toContain("3 sandboxes are running.");
    expect(one?.confirm).toBe("Restart runtime");
    expect(takeManualRestart(), "no manual action: automatic").toBe(false);
    expect(repairConfirm()).toMatchObject({ action: "repair", heading: "Repair the installation?", confirm: "Repair installation" });
  });

  it("restart_also_asks_while_another_client_is_connected", () => {
    expect(restartConfirm(0, 0)).toBeNull();
    expect(restartConfirm(0, 1)?.body).toBe(
      "Another program (CLI, TUI or SDK) is connected to the runtime. Open terminal sessions through the runtime will disconnect."
    );
    expect(restartConfirm(2, 3)?.body).toContain("3 other programs (CLI, TUI or SDK) are connected");
    expect(confirmFor("restart", null, 1)?.body).toContain("1 sandbox is running.");
    expect(confirmFor("restart", null, 0)?.body, "no runtime_info: clients unknown, it asks").toContain(UNKNOWN_CLIENTS);
  });

  it("restart_asks_when_the_other_clients_cannot_be_counted_linux", () => {
    expect(restartConfirm(0, null)?.body).toBe(
      "Other tools connected to the runtime may be disconnected. Open terminal sessions through the runtime will disconnect."
    );
    expect(restartConfirm(2, null)?.body).toContain("2 sandboxes are running. They keep running; their terminals and log views reconnect when the runtime is back. Other tools connected to the runtime may be disconnected.");
    const info = { running_sandboxes: 0, other_clients: null, installed_version: null, bundled_version: null };
    expect(confirmFor("restart", info, 0)?.body).toContain(UNKNOWN_CLIENTS);
    expect(confirmFor("restart", { ...info, other_clients: 0 }, 0)).toBeNull();
  });

  it("repair_says_when_it_replaces_a_newer_installed_runtime", () => {
    expect(repairConfirm("0.5.0", "0.3.1").body.startsWith("This replaces runtime v0.5.0 with the app's v0.3.1. ")).toBe(true);
    expect(repairConfirm("0.3.1", "0.3.1").body).not.toContain("This replaces");
    expect(repairConfirm(null, "0.3.1").body).not.toContain("This replaces");
    expect([olderVersion("0.3.1", "0.5.0"), olderVersion("0.5.0", "0.3.1"), olderVersion("0.3.1-test", "0.3.1")]).toEqual([true, false, false]);
  });

  it("the_outdated_warning_offers_the_restart", () => {
    expect(outdatedMessage("0.3.0", "0.3.1")).toBe("An older runtime (v0.3.0) is running. Restart it to use v0.3.1 — running sandboxes keep running.");
  });
});

describe("runtime files", () => {
  const agent = { file: "exec-agent", reason: "The runtime files are incomplete: exec-agent is missing from /h/guest-bin.", interactive_only: true, warning: false };
  const lib = { file: "libkrunfw", reason: "The runtime files are incomplete: libkrunfw (libkrunfw.5.dylib) is missing from /h/libs.", interactive_only: false, warning: false };
  const gv = { file: "gvproxy", reason: "gvproxy is missing from /h/bin — sandboxes use simpler networking and may clash on ports.", interactive_only: false, warning: true };
  const fix = "Repair the installation (Settings → Runtime & storage).";

  it("blocks_a_create_only_with_a_problem_that_applies_to_it", async () => {
    const { filesBanner, filesBlock } = await import("../src/runtime-state");
    expect(filesBlock(null, true)).toBeNull();
    expect(filesBlock({ problems: [], fix, can_repair: true }, true)).toBeNull();
    expect(filesBlock({ problems: [agent], fix, can_repair: true }, true)).toBe(`${agent.reason} ${fix}`);
    expect(filesBlock({ problems: [agent], fix, can_repair: true }, false)).toBeNull();
    expect(filesBlock({ problems: [agent, lib], fix, can_repair: true }, false)).toBe(`${lib.reason} ${fix}`);
    expect(filesBanner({ problems: [], fix, can_repair: true })).toBeNull();
    expect(filesBanner({ problems: [agent, lib], fix, can_repair: true })).toEqual({ text: `${agent.reason} ${lib.reason}\n${fix}`, blocking: true });
  });

  it("a_missing_gvproxy_is_only_a_warning", async () => {
    const { filesBanner, filesBlock } = await import("../src/runtime-state");
    expect(filesBlock({ problems: [gv], fix, can_repair: true }, true)).toBeNull();
    expect(filesBanner({ problems: [gv], fix, can_repair: true })).toEqual({ text: `${gv.reason}\n${fix}`, blocking: false });
    // With a blocking problem, the blocking one comes first.
    expect(filesBanner({ problems: [gv, lib], fix, can_repair: true })).toEqual({ text: `${lib.reason} ${gv.reason}\n${fix}`, blocking: true });
  });
});
