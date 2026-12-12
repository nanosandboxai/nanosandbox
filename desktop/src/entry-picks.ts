// What a sandbox uses from the Secrets and Environment stores, for the
// picker's instant feedback. A mirror of the Rust `entry_store::effective`
// and `entry_store::tick` (desktop/src-tauri/src/entry_store.rs), which stay
// authoritative: a sandbox's saved picks come back from Rust. Pure: no DOM,
// no IPC.
import type { EntryPicks } from "./ipc/bindings/EntryPicks";
import type { PickRow } from "./ipc/bindings/PickRow";
import type { StoreEntry } from "./ipc/bindings/StoreEntry";
import type { StoreKind } from "./ipc/bindings/StoreKind";

/** No picks: every default, nothing else. */
export const NO_PICKS: EntryPicks = { picked: [], excluded: [] };

/**
 * The ids a sandbox with `picks` uses (`effective`): its picks (one per
 * variable, the first), then every default not excluded whose variable no
 * pick sets (Environment before Secrets, as Rust scans them).
 */
export function effectiveIds(rows: readonly PickRow[], picks: EntryPicks): Set<string> {
  const vars = new Set<string>();
  const used = new Set<string>();
  for (const id of picks.picked) {
    const e = rows.find((r) => r.id === id);
    if (e && !vars.has(e.variable)) {
      vars.add(e.variable);
      used.add(e.id);
    }
  }
  const scan = [...rows.filter((r) => r.kind === "env"), ...rows.filter((r) => r.kind === "secret")];
  for (const e of scan) {
    if (e.default && !picks.excluded.includes(e.id) && !picks.picked.includes(e.id) && !vars.has(e.variable)) {
      vars.add(e.variable);
      used.add(e.id);
    }
  }
  return used;
}

/**
 * Tick (`on`) or untick entry `id` (`tick`). Ticking unticks every other
 * entry for its variable (a default is excluded, a pick dropped); unticking
 * excludes a default and drops a pick. Unknown ids change nothing.
 */
export function tick(rows: readonly PickRow[], picks: EntryPicks, id: string, on: boolean): EntryPicks {
  const entry = rows.find((r) => r.id === id);
  if (!entry) return picks;
  let picked = [...picks.picked];
  const excluded = [...picks.excluded];
  const exclude = (e: PickRow) => {
    picked = picked.filter((p) => p !== e.id);
    if (e.default && !excluded.includes(e.id)) excluded.push(e.id);
  };
  if (!on) {
    exclude(entry);
    return { picked, excluded };
  }
  for (const other of rows) if (other.id !== id && other.variable === entry.variable) exclude(other);
  const kept = excluded.filter((x) => x !== id);
  if (!entry.default && !picked.includes(id)) picked.push(id);
  return { picked, excluded: kept };
}

/**
 * A sandbox's picks from its rows (`sandbox_env_get`): the ticked entries
 * that are not defaults, and the defaults it does not use and whose variable
 * no ticked entry sets. A default that is unticked only because a pick sets
 * its variable (it became a default after the pick) is not excluded: when
 * the pick is unticked, the default applies again.
 */
export function picksFromRows(rows: readonly PickRow[]): EntryPicks {
  const set = new Set(rows.filter((r) => r.ticked).map((r) => r.variable));
  return {
    picked: rows.filter((r) => r.ticked && !r.default).map((r) => r.id),
    excluded: rows.filter((r) => r.default && !r.ticked && !set.has(r.variable)).map((r) => r.id)
  };
}

/** One store entry as a picker row (`ticked` false until computed). */
export function pickRow(kind: StoreKind, e: StoreEntry): PickRow {
  return { id: e.id, kind, name: e.name, variable: e.variable, value: kind === "secret" ? null : e.value, default: e.default, ticked: false, missing: e.missing };
}

/** The picker's rows before a sandbox exists (`store_list` of both stores): Secrets, then Environment. */
export function rowsFromStores(secrets: readonly StoreEntry[], env: readonly StoreEntry[], picks: EntryPicks): PickRow[] {
  const rows = [...secrets.map((e) => pickRow("secret", e)), ...env.map((e) => pickRow("env", e))];
  const used = effectiveIds(rows, picks);
  return rows.map((r) => ({ ...r, ticked: used.has(r.id) }));
}
