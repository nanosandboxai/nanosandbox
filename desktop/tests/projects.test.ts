// The local projects: the lists of the menu and the Projects page, the page
// itself and the menu's lines, on the Vitest IPC stub.
import { afterEach, describe, expect, it } from "vitest";
import type { ProjectEntry } from "../src/ipc/bindings/ProjectEntry";
import type { SandboxRow } from "../src/ipc/bindings/SandboxRow";
import { menuProjects } from "../src/menu";
import type { ProjectFolder } from "../src/ipc/bindings/ProjectFolder";
import { add, choiceFrom, choiceOf, drop, requestOf, tick, ticked } from "../src/launch-sources";
import { projectOptions } from "../src/new-agent";
import type { AddOnPlace } from "../src/ipc/bindings/AddOnPlace";
import { idHere, joinProjects, deleteText, fixedBy, keptBy, knowProjects, projectName, projectOf, projectOfPlaceRow, projectRows, repositoryName, sameRepository, uncategorized } from "../src/projects";
import type { NsbMenu } from "@nanosandbox/ui/menu";
import { clearIpc, ipcCalls, stubIpc } from "./support/ipc";

await import("../src/components/nsb-projects");
await import("../src/components/nsb-rail");

const folder = (path: string, exists = true): ProjectFolder => ({ path, exists, git: false, address: null, branch: null });
const repository = (address: string) => ({ address, name: repositoryName(address), copy: null });
const entry = (name: string, p: Partial<ProjectEntry> = {}): ProjectEntry => ({ id: `/code/${name}`, name, folders: [folder(`/code/${name}`)], repositories: [], last_used_ms: 0, ...p });
const box = (name: string, project: string | null, project_id: string | null = null): SandboxRow => ({ project_id, folders: [],  name, image: "i", agent: null, model: null, state: "running", overdue: false, saving_bytes: null, ends_with_run: null, exit_code: null, ports: [], project, branch: null, started_at_ms: null, labels: {} });
const text = (n: Node | null | undefined) => (n?.textContent ?? "").replace(/\s+/g, " ").trim();

async function mount<K extends "nsb-projects" | "nsb-rail">(tag: K, props: Partial<HTMLElementTagNameMap[K]>): Promise<HTMLElementTagNameMap[K]> {
  const el = Object.assign(document.createElement(tag), props);
  document.body.append(el);
  await el.updateComplete;
  return el;
}

/** Every `name` event's detail. */
function heard(el: HTMLElement, name: string): unknown[] {
  const got: unknown[] = [];
  el.addEventListener(name, (e) => got.push((e as CustomEvent).detail));
  return got;
}

/** Choose what a project is made from in an Add project menu. */

afterEach(() => {
  document.body.replaceChildren();
  localStorage.clear();
  clearIpc();
  knowProjects([]);
});

describe("project lists", () => {
  it("names_a_folder_on_every_platform", () => {
    expect(["/code/app/", "C:\\code\\app", "/"].map(projectName)).toEqual(["app", "app", "/"]);
  });

  it("a_sandbox_says_its_project_or_is_of_its_folder", () => {
    knowProjects([entry("web", { id: "web-shop", name: "Web shop" })]);
    expect(["web-shop", "/else/x"].map(projectName)).toEqual(["Web shop", "x"]);
    expect(projectOf(box("a", "/code/web", "web-shop"))).toBe("web-shop");
    // "" says none; one from before doesn't say it.
    expect(projectOf(box("a", "/code/web", ""))).toBeNull();
    expect(projectOf(box("a", "/code/web"))).toBe("/code/web");
  });

  it("the_same_repository_over_https_and_ssh", () => {
    const https = "https://github.com/acme/shop.git";
    expect(["git@github.com:acme/shop.git", "ssh://git@github.com:22/acme/shop", "https://github.com/Acme/shop/"].map((a) => sameRepository(a, https))).toEqual([true, true, true]);
    expect(sameRepository("https://github.com/acme/api", https)).toBe(false);
    expect([https, "git@host:shop.git", "/code/shop/"].map(repositoryName)).toEqual(["acme/shop", "shop", "shop"]);
  });

  it("joins_the_known_projects_with_those_only_sandboxes_name", () => {
    const rows = projectRows([entry("web"), entry("api")], [box("a", "/code/web"), box("b", "/code/web"), box("c", "/other/x"), box("d", null), box("e", "/n/uncategorized/e")]);
    expect(rows.map((r) => [r.name, r.sandboxes, r.known])).toEqual([
      ["web", ["a", "b"], true],
      ["api", [], true],
      ["x", ["c"], false]
    ]);
    expect(rows.map(keptBy)).toEqual(["2 sandboxes work in this folder. Remove them first.", null, "A sandbox works in this folder. Remove that sandbox first."]);
  });

  it("the_sandboxes_of_a_deleted_project_go_on_without_one", () => {
    const shop = entry("shop", { id: "p-1" });
    const [one, two] = [box("a", "/code/web", "p-1"), box("b", "/code/web", "p-2")];
    // p-2 was deleted: its sandbox is not put under the project of its folder either.
    const all = [shop, entry("web")];
    expect([projectOf(one, all), projectOf(two, all)]).toEqual(["p-1", null]);
    expect(projectRows(all, [one, two]).map((r) => [r.name, r.sandboxes])).toEqual([["shop", ["a"]], ["web", []]]);
    expect(uncategorized([one, two], [], all)).toEqual(["b"]);
    // While the projects aren't read, it isn't known.
    expect(projectOf(two, null)).toBe("p-2");
    const [row] = projectRows(all, [one]);
    expect(keptBy(row)).toBeNull();
    expect(deleteText(row)).toContain("Its sandbox goes on, under Uncategorized.");
  });

  it("the_menu_lists_projects_with_sandboxes_the_selected_one_and_the_last_used", () => {
    const known = ["p1", "p2", "p3", "p4", "p5"].map((n) => entry(n));
    const names = (query = "", selected: string | null = null) => menuProjects([box("a", "/code/p5"), box("b", null), box("c", "/n/uncategorized/c"), box("d", "C:\\n\\uncategorized\\d")], query, known, selected).map((p) => p.name);
    expect(names()).toEqual(["p1", "p2", "p3", "p5", "Uncategorized"]);
    expect(names("", "/code/p4")).toEqual(["p1", "p2", "p3", "p4", "p5", "Uncategorized"]);
    // The search looks through all of them.
    expect(names("P4")).toEqual(["p4"]);
  });
});

describe("what a sandbox starts with", () => {
  const shop = entry("shop", { id: "shop", folders: [folder("/a/web"), folder("/a/api"), folder("/a/old", false)], repositories: [repository("https://h.io/a/one")] });
  const values = (list: { value: string }[]) => list.map((s) => s.value);

  it("the_only_one_is_ticked_and_else_the_ones_of_the_last_sandbox", () => {
    expect(values(ticked(choiceOf(entry("web"))))).toEqual(["/code/web"]);
    expect(ticked(choiceOf(shop))).toEqual([]);
    const last = choiceOf(shop, { project: "shop", folders: ["/a/api", "/a/old", "/gone"], repositories: [] });
    // One that isn't there any more can't be used.
    expect([last.kind, values(ticked(last))]).toEqual(["folders", ["/a/api"]]);
    const git = choiceOf(shop, { project: "shop", folders: [], repositories: [{ address: "https://h.io/a/one", branch: null }] });
    expect([git.kind, values(ticked(git))]).toEqual(["repositories", ["https://h.io/a/one"]]);
    expect(choiceOf(entry("x", { folders: [], repositories: shop.repositories })).kind).toBe("repositories");
  });

  it("one_added_for_the_sandbox_stays_when_the_project_changes", () => {
    const source = { value: "/tmp/notes", name: "notes", ticked: false, own: false, off: null, copy: null };
    const one = add(choiceOf(shop), source);
    expect(ticked(one)).toEqual([{ ...source, ticked: true, own: true }]);
    const other = choiceOf(entry("web"), null, one);
    expect(values(other.folders)).toEqual(["/code/web", "/tmp/notes"]);
    expect(values(choiceOf(undefined, null, other).folders)).toEqual(["/tmp/notes"]);
    expect(values(drop(other, "/tmp/notes").folders)).toEqual(["/code/web"]);
    // Adding one that is offered already only ticks it.
    expect(ticked(add(choiceOf(shop), { ...source, value: "/a/web" })).map((s) => s.own)).toEqual([false]);
  });

  it("the_request_has_one_kind", () => {
    const both = tick(tick(choiceOf(shop), "/a/web", true), "/a/api", true);
    expect(requestOf(both)).toEqual({ project: null, project_mode: "folder", sources: { project: "shop", folders: ["/a/web", "/a/api"], repositories: [] } });
    const git = { ...both, kind: "repositories" as const };
    expect(requestOf(git)).toEqual({ project: null, project_mode: "git", sources: { project: "shop", folders: [], repositories: [{ address: "https://h.io/a/one", branch: null }] } });
    expect(requestOf(tick(git, "https://h.io/a/one", false))).toMatchObject({ project: null, project_mode: "folder" });
    expect(requestOf(choiceOf(entry("web")))).toMatchObject({ project: "/code/web", project_mode: "folder" });
  });

  it("a_form_opens_with_what_it_is_asked_for", () => {
    const of = (initial: Parameters<typeof choiceFrom>[0]) => {
      const c = choiceFrom(initial, [shop, entry("web")]);
      return [c.project, c.kind, values(ticked(c))];
    };
    expect(of({})).toEqual([null, "folders", []]);
    expect(of({ project: "/code/web" })).toEqual(["/code/web", "folders", ["/code/web"]]);
    expect(of({ project: "/else" })).toEqual([null, "folders", ["/else"]]);
    expect(of({ project: "/else", branch: "x" })).toEqual([null, "repositories", ["/else"]]);
    // A branch is one of a copy of the folder's repository.
    expect(of({ project: "/code/web", branch: "x" })).toEqual(["/code/web", "repositories", ["/code/web"]]);
    // A form that comes back has what it had.
    expect(of({ project: "/a/web", sources: { project: "shop", folders: ["/a/web", "/mine"], repositories: [] } })).toEqual(["shop", "folders", ["/a/web", "/mine"]]);
    expect(of({ sources: { project: "/code/web", folders: [], repositories: [] } })).toEqual(["/code/web", "folders", []]);
  });
});

describe("nsb-projects", () => {
  it("lists_the_projects_and_shows_one", async () => {
    stubIpc({ project_reveal: () => null });
    const web = entry("web", { repositories: [repository("https://github.com/acme/web.git")] });
    const el = await mount("nsb-projects", { projects: [web, entry("notes", { folders: [] }), entry("old", { folders: [folder("/code/old", false)] })], sandboxes: [box("a", "/code/web"), box("b", null)] });
    const root = el.shadowRoot!;
    const rows = () => [...root.querySelectorAll<HTMLElement>("tbody tr")];
    expect(rows().map(text)).toEqual(["web web acme/web 1 never", "notes — — — never", "old Folder not found — — never", "Uncategorized — — 1 —"]);
    const [open, forget, create, edit] = ["nsb-open-project", "nsb-forget-project", "nsb-new-agent", "nsb-edit-project"].map((n) => heard(el, n));
    // The icon at the row's end opens the Workspace, not the drawer.
    rows()[0].querySelector<HTMLElement>("nsb-icon-button")!.click();
    rows()[3].querySelector<HTMLElement>("nsb-icon-button")!.click();
    await el.updateComplete;
    expect(root.querySelector("nsb-project-drawer")).toBeNull();
    rows()[0].click();
    await el.updateComplete;
    const drawer = root.querySelector("nsb-project-drawer")!;
    await drawer.updateComplete;
    const button = (label: string) => drawer.shadowRoot!.querySelector<HTMLElement & { disabled: boolean }>(`nsb-icon-button[label="${label}"]`)!;
    // One with a sandbox can't be deleted.
    expect(button("Delete project").disabled).toBe(true);
    button("Edit project").click();
    button("Launch agent").click();
    drawer.shadowRoot!.querySelector<HTMLElement>("button.line")!.click();
    expect(ipcCalls).toContain("project_reveal");
    el.shown = "/code/old";
    await el.updateComplete;
    await drawer.updateComplete;
    button("Delete project").click();
    await el.updateComplete;
    expect(forget).toEqual([]);
    root.querySelector<HTMLElement>('nsb-dialog nsb-button[variant="danger"]')!.click();
    expect([open, create, edit, forget]).toEqual([["/code/web"], [{ project: null }, { project: "/code/web" }], ["/code/web"], ["/code/old"]]);
  });

  it("an_empty_page_offers_to_add_one", async () => {
    const el = await mount("nsb-projects", { projects: [] });
    expect(text(el.shadowRoot!.querySelector(".blank h3"))).toBe("No projects yet");
    const add = heard(el, "nsb-add-project");
    el.shadowRoot!.querySelector<HTMLElement>(".blank nsb-button")!.click();
    expect(add).toEqual([null]);
  });
});

describe("the menu", () => {
  it("adds_opens_and_folds_projects", async () => {
    const el = await mount("nsb-rail", { slim: false, projects: ["p1", "p2", "p3", "p4"].map((n) => entry(n)), sandboxes: [box("a", "/code/p1")] });
    const root = el.shadowRoot!;
    const button = (title: string) => root.querySelector<HTMLButtonElement>(`button[title="${title}"]`)!;
    expect([...root.querySelectorAll(".pj")].map(text)).toEqual(["p1 1", "p2 0", "p3 0", "p4 0"]);
    const [add, page, open, create] = ["nsb-add-project", "nsb-navigate", "nsb-open-project", "nsb-new-agent"].map((n) => heard(el, n));
    button("New project").click();
    button("Projects").click();
    button("/code/p2").click();
    root.querySelector<HTMLButtonElement>('button[aria-label="Launch agent in p2"]')!.click();
    expect([add, page, open, create]).toEqual([[null], ["projects"], ["/code/p2"], [{ project: "/code/p2" }]]);
    expect(root.querySelectorAll(".sandbox")).toHaveLength(1);
    root.querySelector<HTMLButtonElement>('button[aria-label="Sandboxes of p1"]')!.click();
    await el.updateComplete;
    expect(root.querySelectorAll(".sandbox")).toHaveLength(0);
    el.projects = [...el.projects, entry("p5")];
    await el.updateComplete;
    expect(text(root.querySelector(".all"))).toBe("Show all 5");
  });

  it("the_account_button_opens_settings_shortcuts_the_palette_and_about", async () => {
    const el = await mount("nsb-rail", { slim: false });
    const menu = el.shadowRoot!.querySelector<NsbMenu>("nsb-menu[label=Account]")!;
    expect(menu.items.map((i) => ("label" in i ? i.label : "-"))).toEqual(["Settings", "Keyboard shortcuts", "Command palette", "-", "About Nanosandbox"]);
    const [page, section, palette] = ["nsb-navigate", "nsb-open-section", "nsb-open-palette"].map((n) => heard(el, n));
    for (const value of ["settings", "shortcuts", "palette", "about"]) menu.dispatchEvent(new CustomEvent("select", { detail: { value } }));
    expect([page, section, palette]).toEqual([["settings"], ["shortcuts", "about"], [""]]);
  });

  it("the_slim_menus_search_widens_it_for_now", async () => {
    const el = await mount("nsb-rail", { slim: true });
    el.shadowRoot!.querySelector<HTMLButtonElement>('button[title="Search"]')!.click();
    await el.updateComplete;
    await el.updateComplete;
    expect(el.slim).toBe(false);
    expect(el.shadowRoot!.activeElement?.tagName).toBe("NSB-TEXT-FIELD");
    expect(localStorage.getItem("menu.slim")).toBeNull();
  });
});

describe("projects of a place", () => {
  const shop = "https://github.com/acme/shop";
  const lab = (p: Partial<AddOnPlace> = {}): AddOnPlace => ({
    id: "lab", name: "Acme Lab", icon: "cloud", off: null, sandboxes: [],
    projects: [{ id: "p-1", name: "shop", revision: "3", agent: "codex", repositories: [{ address: shop, branch: "main" }], last_used_ms: 5 }],
    ...p
  });
  const its = (project_id?: string) => ({ key: "lab/a1", place: lab(), box: { id: "a1", name: "one", agent: "claude", state: "running" as const, project: "shop", project_id, branch: null, started_ms: null, ends_ms: null, note: null, paused: false, steps: [], problem: null, facts: [], can: [] } });

  it("a_project_of_a_place_can_be_changed_when_the_place_says_which_state_it_shows", () => {
    const [now] = projectRows(joinProjects([], [lab()]), []);
    expect([fixedBy(now), keptBy(now)]).toEqual([null, null]);
    expect(deleteText(now)).toBe("It is deleted in Acme Lab, for all your devices. This can't be undone.");
    const [old] = projectRows(joinProjects([], [lab({ projects: [{ ...lab().projects![0], revision: null }] })]), []);
    expect([fixedBy(old), keptBy(old)]).toEqual(["Change it in Acme Lab's web app", "Change it in Acme Lab's web app"]);
    const [away] = projectRows(joinProjects([], [lab({ projects_old: "Can't reach the lab" })]), []);
    expect(fixedBy(away)).toBe(away.away!.off);
    expect(fixedBy(away)).not.toBeNull();
  });

  it("a_sandbox_of_a_place_is_of_the_project_that_the_place_keeps_and_no_other", () => {
    // This computer has one with the same name and the same repository.
    const all = joinProjects([entry("shop", { repositories: [repository(shop)], last_used_ms: 9 })], [lab()]);
    expect(all.map((p) => p.id)).toEqual(["/code/shop", "lab/p-1"]);
    expect(projectOfPlaceRow(its("p-1"), all)?.id).toBe("lab/p-1");
    // Without one, and with one that isn't known, it is under Uncategorized.
    for (const id of [undefined, "p-9", "/code/shop"]) {
      expect(projectOfPlaceRow(its(id), all)).toBeUndefined();
      expect(uncategorized([], [its(id)], all)).toEqual(["one"]);
      expect(projectRows(all, [], [its(id)]).flatMap((r) => r.boxes)).toEqual([]);
    }
    // One of another place with the same id isn't it.
    expect(projectOfPlaceRow({ ...its("p-1"), place: { ...lab(), id: "other" } }, all)).toBeUndefined();
  });

  it("a_moved_project_is_listed_once_and_says_when_it_cant_be_used", () => {
    const own = entry("web", { moved: { place: "lab", project: "p-1" }, last_used_ms: 1 });
    const at = (...places: AddOnPlace[]) => joinProjects([own], places);
    expect(at(lab()).map((p) => [p.id, p.name, p.away?.off, p.away?.gone])).toEqual([["/code/web", "shop", null, false]]);
    expect(at(lab({ projects: [] }))[0].away).toMatchObject({ gone: true, off: "Acme Lab doesn't have this project any more." });
    expect(at(lab({ off: "Sign in first.", projects: [] }))[0].away).toMatchObject({ gone: false, off: "Sign in first." });
    expect(at(lab({ projects: undefined }))[0].away).toMatchObject({ gone: false, off: "The projects in Acme Lab aren't read yet." });
    expect(at()[0].away).toMatchObject({ gone: false });
    expect(at(lab({ projects_old: "Offline" }))[0].away?.off).toBe("Offline");
    // Its sandboxes there are still under it.
    expect(projectOfPlaceRow(its("p-1"), at(lab()))?.id).toBe("/code/web");
  });

  it("a_launch_in_a_place_sends_no_id_of_it_to_this_computer", () => {
    const [project] = joinProjects([], [lab()]);
    const choice = choiceOf(project);
    expect(ticked(choice).map((s) => s.value)).toEqual([shop]);
    expect(requestOf(choice).project).toBeNull();
    expect([idHere("lab/p-1"), idHere("/code/shop"), idHere("web-shop"), idHere(null)]).toEqual([null, "/code/shop", "web-shop", null]);
    expect(projectOptions(joinProjects([entry("shop")], [lab()]), true).map((o) => o.group ?? "")).toEqual(["", "", expect.stringMatching(/^On this /), "In Acme Lab"]);
  });
});
