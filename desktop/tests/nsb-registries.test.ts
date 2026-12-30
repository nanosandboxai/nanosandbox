// The logins for private image registries: the Images page's second view.
import { afterEach, describe, expect, it } from "vitest";
import type { RegistryLogin } from "../src/ipc/bindings/RegistryLogin";
import { registryError } from "../src/validation";
import { clearIpc, stubIpc } from "./support/ipc";

await import("../src/components/nsb-registries");
type View = HTMLElementTagNameMap["nsb-registries"];

const root = (el: Element) => el.shadowRoot as ShadowRoot;
const text = (n: Element | null | undefined) => (n?.textContent ?? "").replace(/\s+/g, " ").trim();
const settle = async (el: View) => {
  await new Promise((r) => setTimeout(r, 0));
  await el.updateComplete;
};
const type = (el: View, field: string, value: string) => root(el).querySelector(`nsb-text-field.${field}`)!.dispatchEvent(new CustomEvent("input", { detail: { value } }));
const primary = (el: View) => root(el).querySelector<HTMLElement & { disabled: boolean }>('nsb-dialog.login nsb-button[variant="filled"]')!;

async function mount(rows: RegistryLogin[], save: (a: Record<string, unknown>) => unknown = () => rows, remove: (a: Record<string, unknown>) => unknown = () => []): Promise<View> {
  stubIpc({ registry_logins: () => rows, registry_login_save: save, registry_login_remove: remove });
  const el = document.createElement("nsb-registries");
  document.body.append(el);
  await settle(el);
  return el;
}

afterEach(() => {
  document.body.innerHTML = "";
  clearIpc();
});

describe("nsb-registries", () => {
  it("adds_a_login_and_forgets_the_typed_password", async () => {
    const saved: Record<string, unknown>[] = [];
    const el = await mount([], (a) => {
      saved.push(a);
      return [{ registry: "ghcr.io", username: "dana" }];
    });
    expect(text(root(el).querySelector(".blank h3"))).toBe("No private registries yet");
    el.edit();
    await el.updateComplete;
    expect(primary(el).disabled).toBe(true);
    type(el, "registry", "ghcr.io");
    type(el, "username", "dana");
    await el.updateComplete;
    expect(primary(el).disabled).toBe(true); // no password yet
    type(el, "password", "token-1");
    await el.updateComplete;
    primary(el).click();
    await settle(el);
    expect(saved).toEqual([{ registry: "ghcr.io", username: "dana", password: "token-1" }]);
    expect(el.open).toBe(false);
    expect(el.form.password).toBe("");
    expect(text(root(el).querySelector("tbody"))).toContain("ghcr.io dana");
  });

  it("an_edit_without_a_password_keeps_it", async () => {
    const saved: Record<string, unknown>[] = [];
    const row = { registry: "ghcr.io", username: "dana" };
    const el = await mount([row], (a) => {
      saved.push(a);
      return [{ ...row, username: "robot" }];
    });
    el.edit(row);
    await el.updateComplete;
    expect(root(el).querySelector("nsb-text-field.registry")).toBeNull();
    type(el, "username", "robot");
    await el.updateComplete;
    primary(el).click();
    await settle(el);
    expect(saved).toEqual([{ registry: "ghcr.io", username: "robot", password: null }]);
  });

  it("a_failure_stays_in_the_dialog", async () => {
    const el = await mount([], () => {
      throw { code: "Conflict", message: "The registry logins can't be read" };
    });
    el.edit();
    type(el, "registry", "ghcr.io");
    type(el, "username", "dana");
    type(el, "password", "x");
    await el.updateComplete;
    primary(el).click();
    await settle(el);
    expect(el.open).toBe(true);
    expect(text(root(el).querySelector('nsb-dialog.login [role="alert"]'))).toContain("can't be read");
  });

  it("deletes_after_asking_and_tries_one", async () => {
    const removed: Record<string, unknown>[] = [];
    const el = await mount([{ registry: "ghcr.io", username: "dana" }], undefined, (a) => {
      removed.push(a);
      return [];
    });
    const tried: string[] = [];
    el.addEventListener("nsb-try-registry", (e) => tried.push((e as CustomEvent<string>).detail));
    root(el).querySelector<HTMLElement>('[label="Try ghcr.io"]')!.click();
    expect(tried).toEqual(["ghcr.io"]);
    root(el).querySelector<HTMLElement>('[label="Delete the login for ghcr.io"]')!.click();
    await el.updateComplete;
    expect(removed).toEqual([]);
    root(el).querySelector<HTMLElement>('nsb-dialog.confirm nsb-button[solid]')!.click();
    await settle(el);
    expect(removed).toEqual([{ registry: "ghcr.io" }]);
    expect(root(el).querySelector(".blank")).not.toBeNull();
  });

  it("knows_a_registry_from_an_image", () => {
    for (const ok of ["ghcr.io", "https://GHCR.io/", "registry.example.com:5000", "localhost:5000", "localhost", "index.docker.io/v1/"]) expect(registryError(ok), ok).toBe("");
    for (const bad of ["", "ghcr", "ghcr.io/acme", "http://ghcr.io", "x.io:0", "x.io:70000", "-a.io", "a..io"]) expect(registryError(bad), bad).not.toBe("");
  });
});
