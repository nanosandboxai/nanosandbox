// The volumes of the launch form: which ones can be added, and what is said of them.
import { afterEach, describe, expect, it } from "vitest";
import "../src/components/nsb-launch-volumes";
import type { NsbLaunchVolumes } from "../src/components/nsb-launch-volumes";
import type { VolumeRow } from "../src/ipc/bindings/VolumeRow";
import type { ExtraVolume } from "../src/ipc/bindings/ExtraVolume";
import { addExtra, extraProblems, freeVolumes, homeChoice, homeChoices, homeOther, keptInHelp, volumeChoices } from "../src/launch-volumes";

const NOW = 1_800_000_000_000;
const row = (name: string, over: Partial<VolumeRow> = {}): VolumeRow => ({
  name,
  kind: "shared",
  backing: "disk-image · ext4",
  host_path: null,
  used_bytes: 0,
  quota_bytes: null,
  mounted_in: [],
  home_of: null,
  written_by: null,
  saved_at_ms: null,
  versions_error: null,
  ...over
});

afterEach(() => {
  document.body.innerHTML = "";
});

describe("what can be an extra volume", () => {
  it("leaves_out_disk_images_and_the_homes_of_projects", () => {
    const rows = [row("data"), row("docs", { kind: "folder" }), row("image", { kind: "disk_image" }), row("shop", { home_of: "/code/shop" })];
    expect(volumeChoices(rows, NOW).map((v) => v.value)).toEqual(["data", "docs"]);
  });

  it("one_in_use_can_only_be_read", () => {
    const [used, never] = volumeChoices([row("data", { written_by: "web", saved_at_ms: NOW - 7_200_000 }), row("new", { written_by: "api" })], NOW);
    expect(used).toEqual({ value: "data", label: "data (used by the sandbox web)", held: "It is in use by the sandbox web, so this agent can only read it, as saved 2h ago." });
    expect(never.held).toBe("It is in use by the sandbox api, so this agent can only read it.");
    expect(addExtra([], used)).toEqual([{ name: "data", path: "/data", readonly: true }]);
  });

  it("the_first_is_at_data_and_each_is_there_once", () => {
    const all = volumeChoices([row("a"), row("b")], NOW);
    const one = addExtra([], all[0]);
    expect(one).toEqual([{ name: "a", path: "/data", readonly: false }]);
    expect(freeVolumes(all, one).map((v) => v.value)).toEqual(["b"]);
    expect(addExtra(one, all[1])[1].path).toBe("");
    expect(addExtra(one, undefined)).toBe(one);
  });

  it("the_cores_messages_go_to_their_volumes", () => {
    const extras: ExtraVolume[] = [{ name: "a", path: "x", readonly: false }, { name: "ab", path: "/b", readonly: false }];
    const errors = [{ field: "name" as const, message: "a: no" }, { field: "volumes" as const, message: "a: Type a full path such as /data." }];
    expect(extraProblems(errors, extras)).toEqual({ a: "Type a full path such as /data." });
  });
});

it("the_files_are_kept_in_the_projects_volume_a_new_one_or_another", () => {
  const rows = [row("data"), row("docs", { kind: "folder" }), row("image", { kind: "disk_image" }), row("shop", { home_of: "p-1", written_by: "web" }), row("api", { home_of: "p-2" })];
  const said = (own: string | undefined, extras: ExtraVolume[] = []) => homeChoices(rows, own, extras).map((c) => c.label);
  expect(said("shop")).toEqual(["shop (used by the sandbox web)", "A new volume", "data", "api"]);
  // Its own one is new, so there is no other new one. And a volume is there once.
  expect(said(undefined, [{ name: "data", path: "/data", readonly: false }])).toEqual(["A new volume", "shop (used by the sandbox web)", "api"]);
  const values = homeChoices(rows, "shop", []).map((c) => c.value);
  expect(values.map(homeOther)).toEqual([null, "new", { volume: "data" }, { volume: "api" }]);
  expect(values.map((v) => homeChoice(homeOther(v)))).toEqual(values);
});

it("says_which_volume_keeps_the_files", () => {
  const home = { volume: "shop", in_use: false, by: null, has_pane: false };
  expect(keptInHelp({ home })).toBe("It goes on with the volume shop.");
  expect(keptInHelp({ home: { ...home, in_use: true, by: "web" } })).toMatch(/^The volume shop is in use by the sandbox web, so this one starts with a copy\./);
  expect(keptInHelp({ home: { ...home, in_use: true } })).toContain("another sandbox");
  expect(keptInHelp({ new_home: "shop" })).toBe("");
});

describe("nsb-launch-volumes", () => {
  async function mount(part: Partial<NsbLaunchVolumes>) {
    const el = document.createElement("nsb-launch-volumes");
    Object.assign(el, part);
    const sent: ExtraVolume[][] = [];
    el.addEventListener("nsb-extras", (e) => sent.push((e as CustomEvent<ExtraVolume[]>).detail));
    document.body.append(el);
    await el.updateComplete;
    return { el, sent, q: (s: string) => el.shadowRoot!.querySelector<HTMLElement & { error?: string; disabled?: boolean }>(s) };
  }
  const volumes = volumeChoices([row("data"), row("held", { written_by: "web", saved_at_ms: NOW })], NOW);

  it("shows_nothing_without_a_volume", async () => {
    const { el } = await mount({});
    expect(el.shadowRoot!.querySelector(".title, nsb-select")).toBeNull();
  });

  it("adds_edits_and_removes_one", async () => {
    const extras = [{ name: "data", path: "/data", readonly: false }];
    const { sent, q } = await mount({ volumes, extras, problems: { data: "No." } });
    expect(q("nsb-text-field")!.error).toBe("No.");
    q("nsb-select")!.dispatchEvent(new CustomEvent("change", { detail: { value: "held" } }));
    q("nsb-text-field")!.dispatchEvent(new CustomEvent("input", { detail: { value: " /cache " } }));
    q("nsb-icon-button")!.click();
    expect(sent).toEqual([[...extras, { name: "held", path: "", readonly: true }], [{ ...extras[0], path: "/cache" }], []]);
  });

  it("an_empty_path_is_not_wrong_yet_and_a_held_one_stays_read_only", async () => {
    const { q } = await mount({ volumes, extras: [{ name: "held", path: "", readonly: true }], problems: { held: "Type a full path such as /data." } });
    expect(q("nsb-text-field")!.error).toBe("");
    expect(q("nsb-checkbox")!.disabled).toBe(true);
    expect(q(".help")!.textContent).toContain("can only read it");
  });
});
