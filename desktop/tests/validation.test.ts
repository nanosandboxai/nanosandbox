import { afterEach, describe, expect, it } from "vitest";
import cases from "./validation-cases.json";
import { RULES, gbToMb, hostLimits, mbToGb, problem, setHostLimits, type FieldRules } from "../src/validation";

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
    case "scrollback":
      return RULES.scrollback;
    case "name":
      return RULES.name;
    case "branch":
      return RULES.branch;
    case "model":
      return RULES.model(cases.models);
    case "prompt":
      return RULES.prompt;
    case "secret_name":
      return RULES.secretName;
    case "secret_value":
      return RULES.secretValue;
    case "project":
      return RULES.project;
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

  it("converts memory between the field (GB) and the request (MiB)", () => {
    expect(mbToGb(2048)).toBe("2");
    expect(mbToGb(2560)).toBe("2.5");
    expect(gbToMb("2.5")).toBe(2560);
  });
});
