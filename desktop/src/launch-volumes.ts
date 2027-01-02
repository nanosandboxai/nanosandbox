// The volumes of the launch form: the one that keeps the files, and the extra ones (no DOM, no IPC).
import { ago } from "./format";
import type { CheckMessage } from "./ipc/bindings/CheckMessage";
import type { CreateCheck } from "./ipc/bindings/CreateCheck";
import type { ExtraVolume } from "./ipc/bindings/ExtraVolume";
import type { OtherHome } from "./ipc/bindings/OtherHome";
import type { VolumeRow } from "./ipc/bindings/VolumeRow";

/** A volume that can be added. */
export interface VolumeChoice {
  value: string;
  label: string;
  /** Why it can only be read now, as a sentence; null: it can be written, too. */
  held: string | null;
}

/** Where the first extra volume is, unless another path is typed. */
const FIRST_PATH = "/data";

function volumeLabel({ name, written_by: by }: VolumeRow): string {
  return by === null ? name : `${name} (used by the sandbox ${by})`;
}

/** The Volume choices that name no volume. (A name has no slash.) */
const OWN = "/own";
const NEW = "/new";

/**
 * Where the files can be kept: in the project's own volume (a new one until it has `own`), another
 * new one, or any other shared volume that is not an extra one of this sandbox.
 */
export function homeChoices(rows: readonly VolumeRow[], own: string | undefined, extras: readonly ExtraVolume[]): { value: string; label: string }[] {
  const mine = rows.find((v) => v.name === own);
  const others = rows.filter((v) => v.kind === "shared" && v !== mine && !extras.some((e) => e.name === v.name));
  const fresh = { value: own === undefined ? OWN : NEW, label: "A new volume" };
  return [...(own === undefined ? [] : [{ value: OWN, label: mine ? volumeLabel(mine) : own }]), fresh, ...others.map((v) => ({ value: v.name, label: volumeLabel(v) }))];
}
export function homeChoice(other: OtherHome | null): string {
  return other === null ? OWN : other === "new" ? NEW : other.volume;
}
export function homeOther(value: string): OtherHome | null {
  return value === OWN ? null : value === NEW ? "new" : { volume: value };
}

/** What of this computer can be an extra volume: a disk image and the home of a project can't. */
export function volumeChoices(rows: readonly VolumeRow[], now: number): VolumeChoice[] {
  return rows
    .filter((v) => v.kind !== "disk_image" && v.home_of === null)
    .map((v) => {
      const by = v.written_by;
      const saved = v.saved_at_ms === null ? "" : `, as saved ${ago(v.saved_at_ms, now) ?? "just now"}`;
      return {
        value: v.name,
        label: volumeLabel(v),
        held: by === null ? null : `It is in use by the sandbox ${by}, so this agent can only read it${saved}.`
      };
    });
}

/** The ones that are not added yet. */
export function freeVolumes(volumes: readonly VolumeChoice[], extras: readonly ExtraVolume[]): VolumeChoice[] {
  return volumes.filter((v) => !extras.some((e) => e.name === v.value));
}

export function addExtra(extras: readonly ExtraVolume[], volume: VolumeChoice | undefined): readonly ExtraVolume[] {
  if (!volume) return extras;
  const path = extras.some((e) => e.path === FIRST_PATH) ? "" : FIRST_PATH;
  return [...extras, { name: volume.value, path, readonly: volume.held !== null }];
}

/** The core's messages for the extra volumes, by volume: each starts with the name of its volume. */
export function extraProblems(errors: readonly CheckMessage[], extras: readonly ExtraVolume[]): Record<string, string> {
  const of = (name: string) => errors.find((m) => m.field === "volumes" && m.message.startsWith(`${name}: `))?.message.slice(name.length + 2);
  return Object.fromEntries(
    extras.flatMap(({ name }) => {
      const why = of(name);
      return why ? [[name, why]] : [];
    })
  );
}

/** What the volume that keeps the files is, of the last check that said so. */
export type KeptIn = Pick<CreateCheck, "home" | "new_home" | "own_home">;

/** What becomes of a volume that is there already; "" when a new one is made. */
export function keptInHelp({ home }: KeptIn): string {
  if (!home) return "";
  if (!home.in_use) return `It goes on with the volume ${home.volume}.`;
  return `The volume ${home.volume} is in use by ${home.by ? `the sandbox ${home.by}` : "another sandbox"}, so this one starts with a copy. The copy is a volume of its own; nothing is merged back.`;
}
