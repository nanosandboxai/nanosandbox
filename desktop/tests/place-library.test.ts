import { describe, expect, it } from "vitest";
import type { AddOnPlace } from "../src/ipc/bindings/AddOnPlace";
import type { PlaceEntry } from "../src/ipc/bindings/PlaceEntry";
import { entryReady, givenText, libraryPlaces, newEntry, placeDeleteBody, sentEntry } from "../src/place-library";

const place: AddOnPlace = { id: "lab", name: "Acme Lab", icon: null, off: null, sandboxes: [], projects: [{ id: "p", name: "Payments", revision: "1", agent: null, repositories: [], last_used_ms: null }], library: ["skills"] };
const entry = (more: Partial<PlaceEntry> = {}): PlaceEntry => ({ id: "e", revision: "1", name: "review", about: "", variable: null, all: false, projects: [], sandboxes: 0, sign_in: null, ...more });

describe("the library of a place", () => {
  it("is there only for the kinds that the place names", () => {
    expect(libraryPlaces([place], "skills")).toHaveLength(1);
    expect(libraryPlaces([place], "secrets")).toHaveLength(0);
    expect(libraryPlaces([{ ...place, library: undefined }], "skills")).toHaveLength(0);
  });

  it("says who gets an entry, and counts projects it does not know", () => {
    expect(givenText(entry(), place)).toBe("Chosen at launch");
    expect(givenText(entry({ all: true }), place)).toBe("All sandboxes");
    expect(givenText(entry({ projects: ["p", "x", "y"] }), place)).toBe("Payments and 2 projects");
    expect(givenText(entry({ projects: ["x"] }), place)).toBe("1 project");
  });

  it("names who loses a deleted entry", () => {
    expect(placeDeleteBody("skills", entry(), place)).toBe("Deletes review from Acme Lab. This can't be undone.");
    expect(placeDeleteBody("skills", entry({ projects: ["p"], sandboxes: 1 }), place)).toContain("New sandboxes of Payments no longer get it. 1 sandbox uses it now.");
  });

  it("wants a value for a new secret only", () => {
    const f = { ...newEntry("secrets"), name: "key", variable: "KEY" };
    expect(entryReady("secrets", f, true)).toBe(false);
    expect(entryReady("secrets", { ...f, value: "x" }, true)).toBe(true);
    expect(entryReady("secrets", f, false)).toBe(true);
    expect(entryReady("secrets", { ...f, variable: "not one" }, false)).toBe(false);
  });

  it("wants a password for a new registry only, and says what a deleted login ends", () => {
    const f = { ...newEntry("registries"), name: "ghcr.io", username: "dana" };
    expect(entryReady("registries", f, true)).toBe(false);
    expect(entryReady("registries", { ...f, value: "x" }, true)).toBe(true);
    expect(entryReady("registries", f, false)).toBe(true);
    expect(entryReady("registries", { ...f, name: "ghcr.io/acme", value: "x" }, true)).toBe(false);
    expect(entryReady("registries", { ...f, username: " ", value: "x" }, true)).toBe(false);
    expect(sentEntry("registries", { ...f, username: " dana " })).toMatchObject({ name: "ghcr.io", username: "dana" });
    expect(placeDeleteBody("registries", entry({ name: "ghcr.io", all: true }), place)).toBe("Deletes the login for ghcr.io from Acme Lab. This can't be undone. Its private images can't be used there any more.");
  });

  it("wants a file for a new artifact, and a name for each value of a server", () => {
    expect(entryReady("artifacts", { ...newEntry("artifacts"), name: "a.csv" }, true)).toBe(false);
    expect(entryReady("artifacts", { ...newEntry("artifacts"), name: "a.csv" }, false)).toBe(true);
    const server = { ...newEntry("mcp"), name: "gh", command: "npx" };
    expect(entryReady("mcp", server, true)).toBe(true);
    expect(entryReady("mcp", { ...server, env: [{ name: " ", value: "x" }] }, true)).toBe(false);
    expect(entryReady("mcp", { ...server, transport: "http", url: "ftp://x" }, true)).toBe(false);
  });

  it("sends only the fields of a server's transport", () => {
    const f = { ...newEntry("mcp"), name: " gh ", command: " npx ", args: ["-y", "", "x"], url: "https://old.test", headers: [] };
    expect(sentEntry("mcp", f)).toMatchObject({ name: "gh", command: "npx", args: ["-y", "x"], url: null, headers: null });
    expect(sentEntry("mcp", { ...f, transport: "sse" })).toMatchObject({ url: "https://old.test", command: null, args: null, env: null });
  });
});
