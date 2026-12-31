import { beforeEach, describe, expect, it, vi } from "vitest";
import { clearMocks, mockIPC } from "@tauri-apps/api/mocks";
import type { RepositoryLook } from "../src/ipc/bindings/RepositoryLook";
import { forgetLooks, isLooking, lookAt, repositoryLook } from "../src/repository-looks";

const WEB = "https://github.com/acme/web";
const GOOD: RepositoryLook = { access: "public", branches: ["main"], base: "main", problem: null };

describe("what is known of a repository", () => {
  let asked: string[];
  let answer: () => RepositoryLook | Promise<RepositoryLook>;

  beforeEach(() => {
    clearMocks();
    forgetLooks();
    vi.useRealTimers();
    asked = [];
    answer = () => GOOD;
    mockIPC((cmd, args) => {
      expect(cmd).toBe("project_repository_look");
      asked.push((args as { address: string }).address);
      return answer();
    });
  });

  it("is_asked_for_once_for_all_the_forms", async () => {
    lookAt([WEB, WEB]);
    expect(isLooking(WEB)).toBe(true);
    await vi.waitFor(() => expect(repositoryLook(WEB)).toEqual(GOOD));
    expect(isLooking(WEB)).toBe(false);
    lookAt([WEB]);
    expect(asked).toEqual([WEB]);
  });

  it("a_failed_one_is_asked_for_again_and_keeps_its_answer_until_then", async () => {
    const bad = { access: "none", branches: [], base: null, problem: "No." } as const;
    answer = () => ({ ...bad, branches: [] });
    lookAt([WEB]);
    await vi.waitFor(() => expect(repositoryLook(WEB)).toEqual(bad));
    lookAt([WEB]);
    expect(asked).toHaveLength(1);
    answer = () => GOOD;
    lookAt([WEB], true);
    expect(repositoryLook(WEB)).toEqual(bad);
    await vi.waitFor(() => expect(repositoryLook(WEB)).toEqual(GOOD));
  });

  it("a_question_that_fails_says_why", async () => {
    answer = () => Promise.reject({ code: "Internal", message: "git is gone" });
    lookAt([WEB]);
    await vi.waitFor(() => expect(repositoryLook(WEB)?.problem).toBe("Git is gone."));
    expect(repositoryLook(WEB)?.access).toBeNull();
  });
});
