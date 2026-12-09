// Typed wrappers for environment variables (env_vars.rs, commands/env.rs).
// Names, non-secret values and the `secret` flag come back; a secret's value
// only travels to Rust (sent once, never returned).
import { call } from "./client";
import type { AppEnv } from "./bindings/AppEnv";
import type { EnvImportPick } from "./bindings/EnvImportPick";
import type { EnvImportPreview } from "./bindings/EnvImportPreview";
import type { EnvInput } from "./bindings/EnvInput";
import type { SandboxEnv } from "./bindings/SandboxEnv";

// ── app-wide (Settings → Environment) ───────────────────────────────────

export function envVarsGet(): Promise<AppEnv> {
  return call<AppEnv>("env_vars_get");
}

/** Add or replace an app-wide variable; `value: null` keeps the stored value. */
export function envVarSet(name: string, value: string | null, secret: boolean): Promise<AppEnv> {
  return call<AppEnv>("env_var_set", { name, value, secret });
}

export function envVarDelete(name: string): Promise<AppEnv> {
  return call<AppEnv>("env_var_delete", { name });
}

/** What importing the `.env` file at `path` would save (`sandbox`: compared with that sandbox's own variables). */
export function envImportPreview(path: string, sandbox: string | null = null): Promise<EnvImportPreview> {
  return call<EnvImportPreview>("env_import_preview", { path, sandbox });
}

/** Save the picked rows of `path` as app-wide variables (the file is read again in Rust). */
export function envImportApply(path: string, picks: EnvImportPick[]): Promise<AppEnv> {
  return call<AppEnv>("env_import_apply", { path, picks });
}

// ── per sandbox ─────────────────────────────────────────────────────────

export function sandboxEnvGet(name: string): Promise<SandboxEnv> {
  return call<SandboxEnv>("sandbox_env_get", { name });
}

/** Add or replace one of a sandbox's own variables (applies when it is recreated). */
export function sandboxEnvSet(name: string, v: EnvInput): Promise<SandboxEnv> {
  return call<SandboxEnv>("sandbox_env_set", { name, var: v });
}

export function sandboxEnvDelete(name: string, key: string): Promise<SandboxEnv> {
  return call<SandboxEnv>("sandbox_env_delete", { name, key });
}

/** Set (or clear, `null`) a sandbox's env file. */
export function sandboxEnvFileSet(name: string, path: string | null): Promise<SandboxEnv> {
  return call<SandboxEnv>("sandbox_env_file_set", { name, path });
}

export function sandboxEnvImportApply(name: string, path: string, picks: EnvImportPick[]): Promise<SandboxEnv> {
  return call<SandboxEnv>("sandbox_env_import_apply", { name, path, picks });
}

/** Recreate a sandbox so its saved variables apply; returns its pane id. */
export function sandboxRecreate(name: string): Promise<number> {
  return call<number>("sandbox_recreate", { name });
}
