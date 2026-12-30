// Typed wrappers for the logins of private image registries
// (commands/images.rs). A password only goes in: none is ever read back.
import { call } from "./client";
import type { RegistryLogin } from "./bindings/RegistryLogin";

export function registryLogins(): Promise<RegistryLogin[]> {
  return call<RegistryLogin[]>("registry_logins");
}

/** Add a login, or change it (`password` null: it stays); the new list. */
export function registryLoginSave(registry: string, username: string, password: string | null): Promise<RegistryLogin[]> {
  return call<RegistryLogin[]>("registry_login_save", { registry, username, password });
}

/** Delete the login of `registry`; the new list. */
export function registryLoginRemove(registry: string): Promise<RegistryLogin[]> {
  return call<RegistryLogin[]>("registry_login_remove", { registry });
}
