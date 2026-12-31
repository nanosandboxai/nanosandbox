import { describe, expect, it } from "vitest";
import { ago, countsLine, totalsText } from "../src/components/nsb-branch-changes";
import { commitFirstLabel, prButton, prLead } from "../src/components/nsb-pr-dialog";
import { setupHelp } from "../src/new-agent";
import { projectName } from "../src/projects";
import type { PrInfo } from "../src/ipc/bindings/PrInfo";

const info = (over: Partial<PrInfo> = {}): PrInfo => ({
  branch: "nanosb/a3f9c1",
  base_name: "main",
  bases: ["main"],
  remote: "github.com/acme/app",
  gh: true,
  gh_account: null,
  title: "t",
  body: "",
  uncommitted: 0,
  problem: null,
  on_default: false,
  new_branch: null,
  other_remote: null,
  lfsconfig: false,
  lfs_server: null,
  confirm: [],
  review: { head: "h", commits: [], commit_count: 0, earlier_commits: 0, files: [], file_count: 0, only_in_history: [], only_in_history_count: 0, uncommitted: [], uncommitted_count: 0, uncommitted_state: "s" },
  commit_first: true,
  commit_as: "Dev <dev@example.com>",
  ...over
});

describe("branch changes", () => {
  it("counts_and_totals_read_in_plain_words", () => {
    expect(countsLine({ project: "p", branch: "b", base_name: "main", commits: 1, uncommitted: 0, files: 1, added: 1, removed: 0, large: false })).toBe("1 commit · 1 file");
    expect(countsLine({ project: "p", branch: "b", base_name: "main", commits: 3, uncommitted: 2, files: 5, added: 1, removed: 0, large: false })).toBe("3 commits · 2 uncommitted · 5 files");
    expect(totalsText(60, 0)).toEqual({ add: "+60", del: null });
    expect(totalsText(0, 5)).toEqual({ add: null, del: "−5" });
  });

  it("ages_read_like_the_sketch", () => {
    const now = 1_000_000_000_000;
    expect(ago(now - 10_000, now)).toBe("just now");
    expect(ago(now - 5 * 60_000, now)).toBe("5 min ago");
    expect(ago(now - 3 * 3_600_000, now)).toBe("3 hours ago");
    expect(ago(now - 2 * 86_400_000, now)).toBe("2 days ago");
    expect(ago(now - 8 * 86_400_000, now)).toBe("last week");
    expect(ago(now - 30 * 86_400_000, now)).toBe("4 weeks ago");
  });
});

describe("create pr", () => {
  it("the_button_and_lead_follow_whether_gh_can_open_it", () => {
    expect(prButton(null)).toBe("Create PR");
    expect(prButton(info())).toBe("Create PR");
    expect(prButton(info({ gh: false }))).toBe("Push and open");
    expect(prLead(info())).toBe("Pushes nanosb/a3f9c1 to origin (github.com/acme/app) and opens a pull request with gh. git pushes with your own credentials.");
    expect(prLead(info({ gh_account: "jan" }))).toContain("gh opens it as jan.");
    // A changed address is not named before the ticks show it.
    expect(prLead(info({ confirm: [{ kind: "Address", before: "github.com/acme/app", now: "github.com/someone-else/app" }] }))).toContain("to origin and opens");
    expect(prLead(info({ gh: false }))).toContain("opens GitHub's page for a new pull request");
    expect(commitFirstLabel(1)).toBe("Commit 1 uncommitted file first");
    expect(commitFirstLabel(3)).toBe("Commit 3 uncommitted files first");
  });
});

describe("project setup", () => {
  it("names_the_project_by_its_folder", () => {
    expect(projectName("/Users/me/devdone-labs/nanosandbox/")).toBe("nanosandbox");
    expect(projectName("~/webshop")).toBe("webshop");
    expect(setupHelp("webshop")).toBe("Skills, MCP servers, secrets and variables start as in your last sandbox in webshop.");
  });
});
