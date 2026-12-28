import { describe, expect, it } from "vitest";
import { changesBar, changesRestartTitle, noPending, savedTitle, type SectionPending } from "../src/panel-changes";

const SB = "claude-a3f9c1";
const p = (over: Partial<SectionPending>): SectionPending => ({ ...noPending("skills", SB), ...over });

describe("panel-changes", () => {
  it("adds up both sections and says what they are", () => {
    const b = changesBar(SB, [p({ count: 2, staged: 2 }), p({ kind: "mcp", count: 1, staged: 0 })]);
    expect(b).toEqual({ state: "unapplied", count: 3, detail: "2 skills, 1 MCP server", canDiscard: true, busy: false });
    // Only store edits pending: nothing to discard.
    expect(changesBar(SB, [p({ kind: "mcp", count: 1 })])).toMatchObject({ count: 1, detail: "1 MCP server", canDiscard: false });
  });

  it("asks to restart only when nothing is left to apply", () => {
    expect(changesBar(SB, [p({ restartPending: true })]).state).toBe("restart");
    expect(changesBar(SB, [p({ restartPending: true }), p({ kind: "mcp", count: 1, staged: 1 })]).state).toBe("unapplied");
    expect(changesBar(SB, [p({}), p({ kind: "mcp" })]).state).toBe("none");
  });

  it("ignores a report for another sandbox and passes busy on", () => {
    expect(changesBar(SB, [p({ sandbox: "other", count: 4, staged: 4 })]).state).toBe("none");
    expect(changesBar(SB, [p({ count: 1, staged: 1, busy: true })]).busy).toBe(true);
  });

  it("names the section in the restart dialog and the notification when only one applied", () => {
    expect(changesRestartTitle(SB, { skills: 2 })).toBe("Restart claude-a3f9c1 to load 2 skill changes?");
    expect(changesRestartTitle(SB, { mcp: 1 })).toBe("Restart claude-a3f9c1 to load 1 MCP change?");
    expect(changesRestartTitle(SB, { skills: 1, mcp: 2 })).toBe("Restart claude-a3f9c1 to load 3 changes?");
    expect(savedTitle({ skills: 1 })).toBe("Skills saved — loads on next start");
    expect(savedTitle({ mcp: 1 })).toBe("MCP servers saved — loads on next start");
    expect(savedTitle({ skills: 1, mcp: 1 })).toBe("Skills and MCP servers saved — loads on next start");
  });
});
