// The New sandbox sheet's part for one of the add-on's places
// (docs/desktop-addons.md): the place says which fields it needs, the sheet
// draws them.
import type { AddOnForm } from "./ipc/bindings/AddOnForm";
import type { AddOnLink } from "./ipc/bindings/AddOnLink";
import type { AddOnListed } from "./ipc/bindings/AddOnListed";
import type { AddOnPlace } from "./ipc/bindings/AddOnPlace";
import type { AddOnRepositoryFacts } from "./ipc/bindings/AddOnRepositoryFacts";
import type { AddOnValue } from "./ipc/bindings/AddOnValue";
import type { AddOnWanted } from "./ipc/bindings/AddOnWanted";
import { addonCreate, addonForm, onAddOnProgress, toApiError } from "./ipc/client";
import { errorText } from "./errors";
import { changedBy, groupsOf, type GetsEvent, type GetsGroup } from "./gets";
import type { PlaceKind } from "./ipc/bindings/PlaceKind";
import { thisComputer } from "./projects";
import type { VolumeChoice } from "./launch-volumes";

/** The Runs on value for this computer (no place's id is empty). */
export const HERE = "";

/** How long a text field waits for more typing before the place is asked again (ms). */
const TYPING_MS = 300;

export function runsOnOptions(places: readonly AddOnPlace[]): { value: string; label: string; disabled?: boolean }[] {
  return [{ value: HERE, label: thisComputer() }, ...places.map((p) => ({ value: p.id, label: p.name, disabled: p.off !== null }))];
}

/** What of the project does not go along ("a", "a and b"), or null. */
export function staysText(stays: readonly string[]): string | null {
  return stays.length === 0 ? null : `Only on this computer, so not in the new sandbox: ${stays.join(" and ")}.`;
}

/** A random (version 4) UUID; `crypto.randomUUID` is not there in every web view. */
export function newRequest(): string {
  const b = crypto.getRandomValues(new Uint8Array(16));
  b[6] = (b[6] & 0x0f) | 0x40;
  b[8] = (b[8] & 0x3f) | 0x80;
  const hex = [...b].map((x) => x.toString(16).padStart(2, "0")).join("");
  return [hex.slice(0, 8), hex.slice(8, 12), hex.slice(12, 16), hex.slice(16, 20), hex.slice(20)].join("-");
}

/**
 * The creates whose end is not known, by what was wanted: the same one again
 * must not make a second, also from another sheet. `silent`: a try had no answer.
 */
const open = new Map<string, { request: string; silent: boolean }>();

/** What the sheet wants; the rest of the question is the form's own. */
export type PlaceWanted = Omit<AddOnWanted, "values" | "again" | "picks" | "extras"> & { extras?: AddOnWanted["extras"] };

/** What a place knows of one repository of the list. */
export type RepositoryFacts = Omit<AddOnRepositoryFacts, "address">;

/** The place's form: asked again whenever what the person wants changes. */
export class PlaceForm {
  form: AddOnForm | null = null;
  /** The answer for what is wanted now is on its way. */
  asking = false;
  /** Why there is no answer. */
  error: string | null = null;
  /** What a create is doing. */
  progress = "";
  private values: Record<string, AddOnValue> = {};
  /** What was ticked or unticked of what it gets. */
  private picks: Record<string, boolean> = {};
  private wanted: PlaceWanted | null = null;
  private asked = "null";
  private lookAgain = false;
  private seq = 0;
  private timer: ReturnType<typeof setTimeout> | null = null;

  constructor(private readonly changed: () => void) {}

  value(id: string): AddOnValue | undefined {
    return this.values[id];
  }

  /** By address; one without an entry is still being checked. */
  get repositories(): Record<string, RepositoryFacts> {
    return Object.fromEntries((this.form?.repositories ?? []).map(({ address, ...facts }) => [address, facts]));
  }

  /** It is only on this computer, so the place can't use it. */
  onlyHere(address: string): boolean {
    return this.form?.only_here.includes(address) ?? false;
  }

  /** How many repositories one sandbox takes there. */
  get most(): number {
    return this.form?.most ?? 1;
  }

  /** Look again at the repositories that could not be read. */
  again(): void {
    this.lookAgain = true;
    this.ask(0);
  }

  /**
   * The sandbox wanted now (without the place's values); null: none in a place.
   * `typed`: the name and the task that the person has typed before it was to run there.
   */
  follow(wanted: PlaceWanted | null, typed: { name?: string | null; task?: string | null } = {}): void {
    const key = JSON.stringify(wanted);
    if (key === this.asked) return;
    const before = this.wanted;
    this.asked = key;
    this.wanted = wanted;
    if (wanted?.place !== before?.place) {
      this.form = null;
      this.values = { ...(typed.name ? { name: typed.name } : {}), ...(typed.task ? { task: typed.task } : {}) };
      this.picks = {};
    } else if (wanted?.agent !== before?.agent) {
      // Another agent doesn't know the model.
      const { model: _, ...rest } = this.values;
      this.values = rest;
    }
    if (wanted?.project !== before?.project || wanted?.place_project !== before?.place_project) {
      // Another project is given other things, and has its own size and time.
      this.picks = {};
      const { name, task } = this.values;
      this.values = { ...(name === undefined ? {} : { name }), ...(task === undefined ? {} : { task }) };
    }
    this.ask(0);
  }

  set(id: string, value: AddOnValue, typing = false): void {
    this.values = { ...this.values, [id]: value };
    this.ask(typing ? TYPING_MS : 0);
  }

  /** The person closed the sheet. */
  stop(): void {
    this.seq++;
    if (this.timer !== null) clearTimeout(this.timer);
    this.timer = null;
  }

  private ask(wait: number): void {
    this.stop();
    this.error = null;
    this.asking = this.wanted !== null;
    this.changed();
    if (this.wanted) this.timer = setTimeout(() => void this.read(), wait);
  }

  private async read(): Promise<void> {
    const { seq, wanted, lookAgain } = this;
    if (!wanted) return;
    let form: AddOnForm | null = null;
    let error: string | null = null;
    try {
      form = await addonForm({ ...wanted, extras: wanted.extras ?? [], again: lookAgain, values: this.values, picks: this.picks });
    } catch (err) {
      error = errorText(err);
    }
    // Something else is wanted by now.
    if (seq !== this.seq) return;
    this.asking = false;
    this.lookAgain = false;
    this.error = error;
    if (form) {
      this.form = form;
      this.values = Object.fromEntries(form.fields.flatMap((f) => (f.value === null ? [] : [[f.id, f.value]])));
    }
    this.changed();
  }

  /** What it gets, for `nsb-gets`. `makes`: what can be added to the place's library here. */
  gets(makes: readonly PlaceKind[] = []): GetsGroup[] {
    return groupsOf(this.form?.gets ?? [], makes);
  }

  /** These are new in the place's library, and made for this sandbox. */
  made(ids: readonly string[]): void {
    this.picks = { ...this.picks, ...Object.fromEntries(ids.map((id) => [id, true])) };
    this.ask(0);
  }

  /** What was done in `nsb-gets`. */
  pick(done: GetsEvent): void {
    // Only what differs, so that what is given stays the place's own answer.
    const changed = changedBy(this.form?.gets ?? [], done);
    if (Object.keys(changed).length === 0) return;
    this.picks = { ...this.picks, ...changed };
    this.ask(0);
  }

  /** What can be an extra volume; null: none can. */
  get volumes(): VolumeChoice[] | null {
    return this.form?.volumes ?? null;
  }

  /** What is wrong with an extra volume, by its name. */
  get extrasProblem(): Record<string, string> {
    return Object.fromEntries(Object.entries(this.form?.extras_problem ?? {}).flatMap(([name, why]) => (why ? [[name, why]] : [])));
  }

  /** Pages of the place's web app that help here; `addonChoose` opens one. */
  get links(): AddOnLink[] {
    return this.form?.links ?? [];
  }

  /** It takes variables only for this sandbox. */
  get takesVariables(): boolean {
    return this.form?.variables ?? false;
  }

  /** Make it, and get its id when the place says it; throws the place's refusal. `variables` are only for this sandbox. */
  async create(place: string, variables: Readonly<Record<string, string>> = {}): Promise<string | null> {
    if (!this.wanted) return null;
    // From the branch that the form showed, also when nobody touched it.
    const facts = this.repositories;
    const from = (r: AddOnListed): AddOnListed => ({ ...r, branch: r.branch ?? facts[r.address]?.base ?? null });
    const repositories = this.wanted.repositories.filter((r) => r.ticked).map(from);
    const wanted: AddOnWanted = { ...this.wanted, extras: this.wanted.extras ?? [], repositories, again: false, values: this.values, picks: this.picks };
    const key = JSON.stringify([wanted, variables]);
    const mine = open.get(key) ?? { request: newRequest(), silent: false };
    open.set(key, mine);
    const { request } = mine;
    const off = await onAddOnProgress((of, text) => {
      if (of !== request) return;
      this.progress = text;
      this.changed();
    });
    try {
      const made = await addonCreate(wanted, request, variables);
      open.delete(key);
      return made;
    } catch (err) {
      const e = toApiError(err);
      // (Internal: the app itself failed, maybe after asking.)
      if (e.code === "NoAnswer" || e.code === "Internal") {
        mine.silent = true;
        // (Another sheet's try may have ended it meanwhile.)
        open.set(key, mine);
        throw { code: "Conflict", message: `${e.message} The sandbox may or may not be in ${place}. Look for it in Sandboxes. If you ask for the same one again, it is not made twice.` };
      }
      // A refusal of this try says nothing of an earlier one without an answer.
      if (!mine.silent || e.code === "RequestOver") open.delete(key);
      throw e;
    } finally {
      off();
      this.progress = "";
      this.changed();
    }
  }
}
