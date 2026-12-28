// A sandbox's skill picks in the picker (skill-picks.ts): the mirror of the
// Rust `skill_store::effective`, ticking and unticking, the staged-change
// count of the Apply bar, and the restart dialog's words.
import { describe, expect, it } from "vitest";
import type { SkillEntry } from "../src/ipc/bindings/SkillEntry";
import type { SandboxSkillsView } from "../src/ipc/bindings/SandboxSkillsView";
import { applyBar, effectiveSkillIds, restartTitle, skillsSupported, stagedChanges, tickSkill } from "../src/skill-picks";

function skill(id: string, name: string, on = false): SkillEntry {
  return { id, name, description: `${name} skill`, source: { kind: "custom", from: null }, default: on, content_hash: `h-${id}`, changed_ms: 0 };
}

const SKILLS = [skill("a", "code-review", true), skill("b", "release-notes", true), skill("c", "pdf"), skill("d", "sql-style")];
const NONE = { picked: [], excluded: [] };

function view(p: Partial<SandboxSkillsView> = {}): SandboxSkillsView {
  return { sandbox: "claude-a3f9c1", managed: true, supported: true, effective: [], picks: NONE, pending_changes: 0, pending_ids: [], restart_pending: false, readonly_files: [], can_recreate: true, ...p };
}

describe("effectiveSkillIds", () => {
  it("is_the_defaults_not_excluded_plus_the_picked", () => {
    expect([...effectiveSkillIds(SKILLS, NONE)].sort()).toEqual(["a", "b"]);
    expect([...effectiveSkillIds(SKILLS, { picked: ["c"], excluded: ["b"] })].sort()).toEqual(["a", "c"]);
    // A picked default stays, even excluded (as Rust: picked wins).
    expect([...effectiveSkillIds(SKILLS, { picked: ["b"], excluded: ["b"] })].sort()).toEqual(["a", "b"]);
    // An id no skill has is ignored.
    expect([...effectiveSkillIds(SKILLS, { picked: ["zz"], excluded: [] })].sort()).toEqual(["a", "b"]);
  });
});

describe("tickSkill", () => {
  it("unticking_a_default_records_it_in_excluded", () => {
    expect(tickSkill(SKILLS, NONE, "a", false)).toEqual({ picked: [], excluded: ["a"] });
  });

  it("ticking_an_excluded_default_takes_it_out_of_excluded_and_picks_nothing", () => {
    expect(tickSkill(SKILLS, { picked: [], excluded: ["a"] }, "a", true)).toEqual({ picked: [], excluded: [] });
  });

  it("ticks_and_unticks_a_skill_that_is_no_default_through_picked", () => {
    const on = tickSkill(SKILLS, NONE, "c", true);
    expect(on).toEqual({ picked: ["c"], excluded: [] });
    expect(tickSkill(SKILLS, on, "c", false)).toEqual({ picked: [], excluded: [] });
  });

  it("unticking_a_picked_default_drops_the_pick_too", () => {
    expect(tickSkill(SKILLS, { picked: ["b"], excluded: [] }, "b", false)).toEqual({ picked: [], excluded: ["b"] });
  });

  it("changes_nothing_for_an_unknown_id", () => {
    const p = { picked: ["c"], excluded: [] };
    expect(tickSkill(SKILLS, p, "zz", true)).toBe(p);
  });
});

describe("stagedChanges", () => {
  it("counts_the_skills_whose_tick_differs_from_the_saved_picks", () => {
    expect(stagedChanges(SKILLS, NONE, NONE)).toBe(0);
    expect(stagedChanges(SKILLS, NONE, { picked: ["c"], excluded: ["a"] })).toBe(2);
    // Ticked back: no change, though the picks lists differ.
    expect(stagedChanges(SKILLS, NONE, { picked: ["a"], excluded: [] })).toBe(0);
  });
});

describe("applyBar", () => {
  it("is_hidden_without_staged_ticks_or_store_changes", () => {
    expect(applyBar(view(), SKILLS, NONE)).toEqual({ show: false, count: 0, staged: 0 });
  });

  it("shows_for_staged_ticks", () => {
    expect(applyBar(view(), SKILLS, { picked: [], excluded: ["a"] })).toEqual({ show: true, count: 1, staged: 1 });
  });

  it("shows_for_skills_edited_in_the_store_since_they_were_applied", () => {
    expect(applyBar(view({ pending_changes: 2, pending_ids: ["a", "b"] }), SKILLS, NONE)).toEqual({ show: true, count: 2, staged: 0 });
  });

  it("adds_staged_ticks_to_the_store_changes", () => {
    expect(applyBar(view({ pending_changes: 1, pending_ids: ["a"] }), SKILLS, { picked: ["c"], excluded: [] })).toEqual({ show: true, count: 2, staged: 1 });
  });

  it("counts_a_skill_both_staged_and_pending_once", () => {
    // pdf was picked and saved but not applied (pending), and is unticked again here.
    const v = view({ picks: { picked: ["c"], excluded: [] }, pending_changes: 1, pending_ids: ["c"] });
    expect(applyBar(v, SKILLS, NONE)).toEqual({ show: true, count: 1, staged: 1 });
  });
});

describe("restartTitle", () => {
  it("names_the_sandbox_and_the_changes", () => {
    expect(restartTitle("claude-a3f9c1", 2)).toBe("Restart claude-a3f9c1 to load 2 skill changes?");
    expect(restartTitle("claude-a3f9c1", 1)).toBe("Restart claude-a3f9c1 to load 1 skill change?");
  });
});

describe("skillsSupported", () => {
  it("is_false_for_the_oh_my_agents_only", () => {
    expect(skillsSupported("claude")).toBe(true);
    expect(skillsSupported("goose")).toBe(true);
    expect(skillsSupported("oh-my-claude")).toBe(false);
    expect(skillsSupported("oh-my-openagent")).toBe(false);
  });
});
