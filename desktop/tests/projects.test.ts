// The local projects: the lists of the menu and the Projects page, the page
// itself and the menu's lines, on the Vitest IPC stub.
import { afterEach, describe, expect, it } from "vitest";
import type { ProjectEntry } from "../src/ipc/bindings/ProjectEntry";
import type { SandboxRow } from "../src/ipc/bindings/SandboxRow";
import { menuProjects } from "../src/menu";
import { keptBy, projectName, projectRows } from "../src/projects";
import type { NsbMenu } from "@nanosandbox/ui/menu";
import { clearIpc, ipcCalls, stubIpc } from "./support/ipc";

await import("../src/components/nsb-projects");
await import("../src/components/nsb-rail");

const entry = (name: string, p: Partial<ProjectEntry> = {}): ProjectEntry => ({ path: `/code/${name}`, name, branch: "main", exists: true, sources: [], last_used_ms: 0, ...p });
const box = (name: string, project: string | null): SandboxRow => ({ name, image: "i", agent: null, model: null, state: "running", overdue: false, saving_bytes: null, ends_with_run: null, exit_code: null, ports: [], project, branch: null, started_at_ms: null, labels: {} });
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
const addFrom = (menu: Element, value: string) => menu.dispatchEvent(new CustomEvent("select", { detail: { value } }));

afterEach(() => {
  document.body.replaceChildren();
  localStorage.clear();
  clearIpc();
});

describe("project lists", () => {
  it("names_a_folder_on_every_platform", () => {
    expect(["/code/app/", "C:\\code\\app", "/"].map(projectName)).toEqual(["app", "app", "/"]);
  });

  it("joins_the_known_projects_with_those_only_sandboxes_name", () => {
    const rows = projectRows([entry("web"), entry("api")], [box("a", "/code/web"), box("b", "/code/web"), box("c", "/other/x"), box("d", null)]);
    expect(rows.map((r) => [r.name, r.sandboxes, r.known])).toEqual([
      ["web", ["a", "b"], true],
      ["api", [], true],
      ["x", ["c"], false]
    ]);
    expect(rows.map(keptBy)).toEqual(["web has 2 sandboxes. Remove them first.", null, "x has a sandbox. Remove it first."]);
  });

  it("the_menu_lists_projects_with_sandboxes_the_selected_one_and_the_last_used", () => {
    const known = ["p1", "p2", "gone", "p3", "p4", "p5"].map((n) => entry(n, { exists: n !== "gone" }));
    const names = (query = "", selected: string | null = null) => menuProjects([box("a", "/code/p5"), box("b", null)], query, known, selected).map((p) => p.name);
    expect(names()).toEqual(["p1", "p2", "p3", "p5", "No project"]);
    expect(names("", "/code/p4")).toEqual(["p1", "p2", "p3", "p4", "p5", "No project"]);
    // The search looks through all of them.
    expect(names("P4")).toEqual(["p4"]);
  });
});

describe("nsb-projects", () => {
  it("lists_the_folders_and_acts_on_one", async () => {
    stubIpc({ project_reveal: () => null });
    const el = await mount("nsb-projects", { projects: [entry("web"), entry("old", { exists: false, branch: null })], sandboxes: [box("a", "/code/web")] });
    const root = el.shadowRoot!;
    const rows = [...root.querySelectorAll("tbody tr")];
    expect(rows.map(text)).toEqual(["web /code/web main 1 —", "old /code/old Folder not found — —"]);
    const [open, forget, create, add] = ["nsb-open-project", "nsb-forget-project", "nsb-new-agent", "nsb-open-folder"].map((n) => heard(el, n));
    const icons = (i: number) => [...rows[i].querySelectorAll("nsb-icon-button")];
    rows[0].querySelector<HTMLElement>(".link")!.click();
    icons(0)[0].click();
    icons(0)[1].click();
    // One with a sandbox stays on the list; a folder that is gone can only be removed.
    expect(icons(0).map((b) => b.disabled)).toEqual([false, false, true]);
    expect(icons(1).map((b) => b.disabled)).toEqual([true, true, false]);
    icons(1)[2].click();
    addFrom(root.querySelector(".pagehead nsb-menu")!, "nsb-open-folder");
    expect([open, create, forget, add]).toEqual([["/code/web"], [{ project: "/code/web" }], ["/code/old"], [null]]);
    expect(ipcCalls).toContain("project_reveal");
  });

  it("a_copied_repository_shows_its_address", async () => {
    const shop = { folder: "", address: "git@github.com:acme/shop.git", branch: "main" };
    const el = await mount("nsb-projects", { projects: [entry("shop", { path: "/home/projects/shop", sources: [shop] }), entry("both", { path: "/p/both", sources: [{ ...shop, folder: "api" }, { ...shop, folder: "web" }] })] });
    const cell = el.shadowRoot!.querySelector<HTMLElement>("td.folder")!;
    expect([text(cell), cell.title]).toEqual(["git@github.com:acme/shop", "git@github.com:acme/shop.git, copied to /home/projects/shop"]);
    const cells = [...el.shadowRoot!.querySelectorAll("td.folder")];
    expect(cells.map(text)).toEqual(["git@github.com:acme/shop", "api, web"]);
    const sources = heard(el, "nsb-project-sources");
    el.shadowRoot!.querySelector<HTMLElement>('nsb-icon-button[label="Repositories of both"]')!.click();
    expect(sources).toEqual(["/p/both"]);
  });

  it("an_empty_page_offers_to_add_one", async () => {
    const el = await mount("nsb-projects", { projects: [] });
    expect(text(el.shadowRoot!.querySelector(".blank h3"))).toBe("No projects yet");
    const [folder, repository] = ["nsb-open-folder", "nsb-add-repository"].map((n) => heard(el, n));
    const menu = el.shadowRoot!.querySelector<NsbMenu>(".blank nsb-menu")!;
    expect(menu.items.map((i) => ("label" in i ? i.label : "-"))).toEqual(["Folder on this computer", "Git repository"]);
    addFrom(menu, "nsb-open-folder");
    addFrom(menu, "nsb-add-repository");
    expect([folder, repository]).toEqual([[null], [null]]);
  });
});

describe("the menu", () => {
  it("adds_opens_and_folds_projects", async () => {
    const el = await mount("nsb-rail", { slim: false, projects: ["p1", "p2", "p3", "p4"].map((n) => entry(n)), sandboxes: [box("a", "/code/p1")] });
    const root = el.shadowRoot!;
    const button = (title: string) => root.querySelector<HTMLButtonElement>(`button[title="${title}"]`)!;
    expect([...root.querySelectorAll(".pj")].map(text)).toEqual(["p1 1", "p2 0", "p3 0", "p4 0"]);
    const [add, page, open, create] = ["nsb-open-folder", "nsb-navigate", "nsb-open-project", "nsb-new-agent"].map((n) => heard(el, n));
    addFrom(button("Add project").parentElement!, "nsb-open-folder");
    button("Projects").click();
    button("/code/p2").click();
    button("New sandbox in p2").click();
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
