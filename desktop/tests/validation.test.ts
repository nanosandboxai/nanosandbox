import { afterEach, describe, expect, it } from "vitest";
import cases from "./validation-cases.json";
import { entryNameError, validVariable } from "../src/env-vars";
import { RULES, gbToMb, gitAddressName, hostLimits, mbToGb, modelNote, normalizeMemory, problem, projectError, setHostLimits, type FieldRules } from "../src/validation";

const GIB = 2 ** 30;

/** The rule each fixture field name stands for (src/validation.ts RULES). */
function rule(field: string): FieldRules {
  switch (field) {
    case "cpus":
      return RULES.cpus();
    case "memory_gb":
      return RULES.memoryGb();
    case "timeout":
      return RULES.timeout;
    case "volume_size_gb":
      return RULES.volumeSizeGb;
    case "scrollback":
      return RULES.scrollback;
    case "name":
      return RULES.name;
    case "branch":
      return RULES.branch;
    case "git_address":
      return RULES.gitAddress;
    case "model":
      return RULES.model;
    case "env_key":
      return RULES.useEnv;
    case "prompt":
      return RULES.prompt;
    case "secret_value":
      return RULES.secretValue;
    case "project":
      return { ...RULES.project, validate: (v: string) => projectError(v, false) };
    case "project_windows":
      return { ...RULES.project, validate: (v: string) => projectError(v, true) };
    case "entry_name":
      return RULES.entryName;
    case "entry_variable":
      return RULES.entryVariable;
    case "skill_name":
      return RULES.skillName;
    case "artifact_name":
      return RULES.artifactName;
    case "catalog_name":
      return RULES.catalogName;
    case "catalog_url":
      return RULES.catalogUrl;
    case "mcp_name":
      return RULES.mcpName;
    case "mcp_url":
      return RULES.mcpUrl;
    case "mcp_header":
      return RULES.mcpHeader;
    default:
      throw new Error(`no rule for ${field}`);
  }
}

afterEach(() => setHostLimits(null));

describe("validation table (shared cases with validation.rs)", () => {
  it("takes the host limits from the bootstrap", () => {
    setHostLimits({ cpu_count: 10, memory_total_bytes: 24.4 * GIB, memory_available_bytes: null, disk_free_bytes: null });
    expect(hostLimits()).toEqual({ cpus: 10, memoryGb: 24 });
    setHostLimits(null);
    expect(hostLimits()).toEqual({ cpus: null, memoryGb: null });
    // Unknown limits: only the lower bound applies.
    expect(problem("999", RULES.cpus())).toBe("");
    expect(problem("0", RULES.cpus())).toBe("Use at least 1");
  });

  for (const c of cases.cases) {
    const value = "repeat" in c && typeof c.repeat === "number" ? c.value.repeat(c.repeat) : c.value;
    const shown = value.length > 24 ? `${value.slice(0, 8)}… (${value.length})` : JSON.stringify(value);
    it(`${c.field} ${shown} → ${c.error === "" ? "ok" : JSON.stringify(c.error)}`, () => {
      setHostLimits({ cpu_count: cases.host.cpus, memory_total_bytes: cases.host.memory_gb * GIB, memory_available_bytes: null, disk_free_bytes: null });
      expect(problem(value, rule(c.field))).toBe(c.error);
    });
  }

  it("a model outside the agent's list is accepted with a note", () => {
    expect(problem("my-new-model", RULES.model)).toBe("");
    expect(modelNote("my-new-model", cases.models)).toBe("Not in this agent's model list. It's passed to the agent as written.");
    expect(modelNote("claude-sonnet-4-5", cases.models)).toBe("");
    expect(modelNote("", cases.models)).toBe("");
    expect(modelNote("any", [])).toBe("");
  });

  it("normalises a saved or agent memory to what the field can hold, with a note", () => {
    expect(normalizeMemory(4096, 24)).toEqual({ text: "4", mb: 4096, note: "" });
    expect(normalizeMemory(3000, 24)).toEqual({ text: "3", mb: 3072, note: "Set to 3 GB (was 2.93 GB): memory goes in 0.5 GB steps up to this computer's RAM" });
    expect(normalizeMemory(256, 24)).toEqual({ text: "0.5", mb: 512, note: "Set to 0.5 GB (was 0.25 GB): memory goes in 0.5 GB steps up to this computer's RAM" });
    expect(normalizeMemory(64 * 1024, 16).mb).toBe(16 * 1024);
    expect(normalizeMemory(64 * 1024, null).mb).toBe(64 * 1024);
  });

  it("converts memory between the field (GB) and the request (MiB)", () => {
    expect(mbToGb(2048)).toBe("2");
    expect(mbToGb(2560)).toBe("2.5");
    expect(gbToMb("2.5")).toBe(2560);
  });
});

describe("store entry Name and Variable", () => {
  it("entryNameError says why a Name can't be saved", () => {
    expect(entryNameError("work-openai")).toBe("");
    expect(entryNameError("prod api (eu)")).toBe("");
    expect(entryNameError("")).toBe("Type a name");
    expect(entryNameError("   ")).toBe("Type a name");
    expect(entryNameError("work ")).toBe("No spaces at the start or end");
    expect(entryNameError("a\u0085b")).toBe("No control characters");
  });

  it("validVariable is whether a Name can be copied into Variable as it is", () => {
    expect(validVariable("OPENAI_API_KEY")).toBe(true);
    expect(validVariable("_x1")).toBe(true);
    expect(validVariable("")).toBe(false);
    expect(validVariable("work-openai")).toBe(false);
    expect(validVariable("1KEY")).toBe(false);
    expect(validVariable("PATH")).toBe(false);
    expect(validVariable("A".repeat(129))).toBe(false);
  });
});

describe("gitAddressName", () => {
  it("is_the_repositorys_own_name", () => {
    const names = ["https://github.com/acme/web.git", "git@github.com:acme/my.app/", "work:shop", "https://git.example.test/a/.dot repo", "https://git.example.test/a/.w%20x", "nonsense"].map(gitAddressName);
    expect(names).toEqual(["web", "my.app", "shop", "", "w-20x", ""]);
  });
});
