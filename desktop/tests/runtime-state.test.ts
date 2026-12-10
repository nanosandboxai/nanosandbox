import { afterEach, describe, expect, it } from "vitest";
import { errorText, unavailableSentence } from "../src/errors";
import { isRecovery, isStarting, runtimeStateLabel, setCurrentRuntimeState } from "../src/runtime-state";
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
    expect(runtimeStateLabel({ kind: "Starting" })).toBe("Starting the runtime…");
    expect(runtimeStateLabel({ kind: "Restarting", attempt: 3 })).toBe("Restarting the runtime…");
    expect(runtimeStateLabel({ kind: "NeedsAttention", reason: "x", log_line: null })).toBe("Runtime needs attention");
    expect(runtimeStateLabel({ kind: "Running" })).toBeNull();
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
