// The agent readiness rule (desktop/src/agent-ready.ts): a pane keeps its
// start-up view over the terminal until the agent it started is ready.
import { describe, expect, it } from "vitest";
import { AgentReadiness, READY_CAP_MS, READY_QUIET_ANY_MS, READY_QUIET_MS, SHOW_AFTER_MS, agentWaitSteps, visibleLines } from "../src/agent-ready";
import type { StartupStep } from "../src/ipc/bindings/StartupStep";

const enc = new TextEncoder();
const bytes = (s: string) => enc.encode(s);

describe("AgentReadiness", () => {
  it("is_ready_once_the_agent_enters_the_alternate_screen", () => {
    const r = new AgentReadiness();
    r.start(1000);
    r.output(bytes("Starting background server...\r\n"), 1100);
    expect(r.check(1200, false)).toBeNull();
    r.output(bytes("\x1b[?1049h\x1b[H"), 1400);
    expect(r.check(1400, false)).toBe("alt-screen");
  });

  it("the_buffer_type_counts_only_after_this_sessions_output", () => {
    const r = new AgentReadiness();
    r.start(0);
    // The previous session's alternate screen, before any new output: not this agent.
    expect(r.check(100, true)).toBeNull();
    r.output(bytes("x"), 150);
    expect(r.check(160, true)).toBe("alt-screen");
  });

  it("an_alt_screen_sequence_split_across_chunks_is_seen", () => {
    const r = new AgentReadiness();
    r.start(0);
    r.output(bytes("\x1b[?10"), 10);
    r.output(bytes("49h"), 20);
    expect(r.check(30, false)).toBe("alt-screen");
  });

  it("is_ready_when_meaningful_output_is_quiet", () => {
    const r = new AgentReadiness();
    r.start(0);
    r.output(bytes("Codex v1\r\nmodel: gpt-5\r\ndirectory: /work\r\n"), 100);
    expect(r.check(100 + READY_QUIET_MS - 1, false)).toBeNull();
    expect(r.check(100 + READY_QUIET_MS, false)).toBe("quiet");
  });

  it("a_static_progress_banner_keeps_it_waiting_however_quiet", () => {
    for (const banner of ["Starting background server...", "Loading model…", "Downloading 45%", "Booting ⠋", "Working |"]) {
      const r = new AgentReadiness();
      r.start(0);
      r.output(bytes(`${banner}\r\n`), 50);
      expect(r.check(60_000, false), banner).toBeNull();
      // ...until its UI is up (or the cap).
      r.output(bytes("\x1b[?1049h"), 60_000);
      expect(r.check(60_001, false), banner).toBe("alt-screen");
    }
  });

  it("any_other_line_then_the_longer_quiet_is_ready", () => {
    const r = new AgentReadiness();
    r.start(0);
    r.output(bytes("Welcome to the agent\r\n"), 50);
    expect(r.check(50 + READY_QUIET_MS, false)).toBeNull();
    expect(r.check(50 + READY_QUIET_ANY_MS - 1, false)).toBeNull();
    // A line that is not progress, then nothing for 3 s: ready (an agent waiting for input after one line).
    expect(r.check(50 + READY_QUIET_ANY_MS, false)).toBe("quiet");
  });

  it("an_unfinished_line_cut_to_its_limit_leaves_no_escape_junk", () => {
    const r = new AgentReadiness();
    r.start(0);
    // One very long unfinished line: what is kept starts at an escape boundary.
    r.output(bytes(`${"\x1b[38;2;10;20;30mab".repeat(400)}`), 10);
    expect(r.detail).toMatch(/^[ab]+…?$/);
  });

  it("a_spinner_redrawing_one_line_keeps_it_waiting", () => {
    const r = new AgentReadiness();
    r.start(0);
    // A spinner redrawing the same line is still one line, and never quiet.
    for (let t = 100; t < 20_000; t += 100) {
      r.output(bytes(`\r\x1b[2K${"⠋⠙⠹"[(t / 100) % 3]} Starting background server...`), t);
      expect(r.check(t + 50, false)).toBeNull();
    }
  });

  it("question_colon_and_yes_no_prompts_are_meaningful", () => {
    for (const prompt of ["Enter your API key:", "Trust this folder?", "Continue (y/N)", "Overwrite [Y/n]"]) {
      const r = new AgentReadiness();
      r.start(0);
      r.output(bytes(`${prompt} `), 10);
      expect(r.check(10 + READY_QUIET_MS, false), prompt).toBe("quiet");
    }
  });

  it("lines_and_escapes_split_across_chunks_are_read_whole", () => {
    const r = new AgentReadiness();
    r.start(0);
    // An escape split across chunks leaves no junk in the detail.
    r.output(bytes("\x1b[3"), 10);
    expect(r.detail).toBe("");
    r.output(bytes("2mHello"), 20);
    expect(r.detail).toBe("Hello");
    // A line split mid-word is one line: two lines in all, not meaningful.
    r.output(bytes(" wor"), 30);
    r.output(bytes("ld\r\nnext\r\n"), 40);
    expect(r.detail).toBe("next");
    expect(r.check(40 + READY_QUIET_MS, false)).toBeNull();
  });

  it("a_prompt_like_last_line_is_meaningful", () => {
    const r = new AgentReadiness();
    r.start(0);
    r.output(bytes("\x1b[1m>\x1b[0m "), 10);
    expect(r.check(10 + READY_QUIET_MS, false)).toBe("quiet");
  });

  it("output_keeps_it_waiting_and_the_cap_reveals_anyway", () => {
    const r = new AgentReadiness();
    r.start(0);
    // A spinner that never stops: never quiet, so only the cap reveals it.
    for (let t = 10; t < READY_CAP_MS; t += 500) r.output(bytes(`\r${"⠋⠙"[(t / 10) % 2 ? 1 : 0]} Starting...`), t);
    expect(r.check(READY_CAP_MS - 1, false)).toBeNull();
    expect(r.check(READY_CAP_MS, false)).toBe("cap");
  });

  it("shows_its_step_only_after_the_no_flash_delay", () => {
    const r = new AgentReadiness();
    expect(r.showStep(10_000)).toBe(false); // not started (the open is under way)
    r.start(1000);
    expect(r.showStep(1000 + SHOW_AFTER_MS - 1)).toBe(false);
    expect(r.showStep(1000 + SHOW_AFTER_MS)).toBe(true);
    // Ready within the delay: never shown.
    const fast = new AgentReadiness();
    fast.start(0);
    fast.output(bytes("\x1b[?1049h"), 100);
    expect(fast.check(100, false)).toBe("alt-screen");
    expect(fast.showStep(SHOW_AFTER_MS + 1)).toBe(false);
  });

  it("the_detail_is_the_latest_visible_line", () => {
    const r = new AgentReadiness();
    r.start(0);
    expect(r.detail).toBe("");
    r.output(bytes("\x1b[32mStarting background server...\x1b[0m\r\n"), 10);
    expect(r.detail).toBe("Starting background server...");
    r.output(bytes("\x1b]0;codex\x07Loading model\r\n\r\n   \r\n"), 20);
    expect(r.detail).toBe("Loading model");
    r.output(bytes(`${"x".repeat(300)}\n`), 30);
    expect(r.detail.length).toBeLessThanOrEqual(120);
  });

  it("nothing_is_checked_before_it_starts", () => {
    const r = new AgentReadiness();
    r.output(bytes("\x1b[?1049h"), 0);
    expect(r.check(100_000, true)).toBeNull();
    r.start(200_000);
    expect(r.check(200_000, false)).toBe("alt-screen");
  });
});

describe("visibleLines", () => {
  it("drops_escape_sequences_and_splits_on_cursor_moves", () => {
    expect(visibleLines("\x1b[2J\x1b[1;1HCodex\x1b[2;1Hmodel gpt-5\x1b[0m")).toEqual(["Codex", "model gpt-5"]);
    expect(visibleLines("a\r\n\r\n  b  \rc")).toEqual(["a", "b", "c"]);
    expect(visibleLines("\x1b]8;;https://x\x1b\\link\x1b]8;;\x1b\\")).toEqual(["link"]);
  });
});

describe("agentWaitSteps", () => {
  const step = (id: string, state: StartupStep["state"], started: number | null, elapsed: number | null): StartupStep => ({
    id,
    label: id,
    state,
    started_ms: started,
    elapsed_ms: elapsed,
    detail: null,
    bytes_done: null,
    bytes_total: null
  });

  it("marks_the_steps_before_done_and_adds_the_agent_step", () => {
    const before = [step("guest", "done", 0, 900), step("attach", "active", 1000, null)];
    const steps = agentWaitSteps(before, { agent: "Codex", startedMs: 1200, detail: "Starting background server...", show: true });
    expect(steps.map((s) => [s.label, s.state, s.elapsed_ms])).toEqual([
      ["guest", "done", 900],
      ["attach", "done", 200],
      ["Starting Codex", "active", null]
    ]);
    expect(steps[2]).toMatchObject({ id: "agent-ready", started_ms: 1200, detail: "Starting background server..." });
  });

  it("says_when_the_agent_continues_its_last_conversation", () => {
    const wait = { agent: "Claude Code", startedMs: 0, show: true, resumed: true };
    expect(agentWaitSteps([], { ...wait, detail: "" })[0]).toMatchObject({ label: "Starting Claude Code", detail: "Continuing the last conversation" });
    expect(agentWaitSteps([], { ...wait, detail: "Loading" })[0].detail).toBe("Continuing the last conversation · Loading");
    expect(agentWaitSteps([], { ...wait, resumed: false, detail: "Loading" })[0].detail).toBe("Loading");
    // Goose only may continue.
    expect(agentWaitSteps([], { ...wait, uncertain: true, detail: "" })[0].detail).toBe("Continuing the last conversation if there is one");
    expect(agentWaitSteps([], { ...wait, uncertain: true, detail: "Loading" })[0].detail).toBe("Continuing the last conversation if there is one · Loading");
  });

  it("leaves_the_agent_step_out_until_it_shows", () => {
    const before = [step("attach", "active", 1000, null)];
    expect(agentWaitSteps(before, { agent: "Codex", startedMs: 1200, detail: "", show: false }).map((s) => s.label)).toEqual(["attach"]);
    // No detail yet: none drawn.
    expect(agentWaitSteps([], { agent: "Codex", startedMs: 0, detail: "", show: true })[0].detail).toBeNull();
  });
});
