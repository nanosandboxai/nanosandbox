// What this computer knows of the Git repositories that a form shows: who can read each
// one, its branches, and why it can't be used. Each is asked for once for all the forms.
import type { ReactiveController, ReactiveControllerHost } from "lit";
import type { RepositoryLook } from "./ipc/bindings/RepositoryLook";
import { errorText } from "./errors";
import { projectRepositoryLook } from "./ipc/client";

/** How long an answer holds: a person who just fixed a sign-in should not wait. */
const GOOD_MS = 5 * 60_000;
const BAD_MS = 5_000;

interface Known {
  look: RepositoryLook | null;
  /** When it was answered; 0 while it is asked for. */
  at: number;
}

let known = new Map<string, Known>();
const listeners = new Set<() => void>();

function keep(address: string, what: Known): void {
  known.set(address, what);
  for (const tell of listeners) tell();
}

/** What is known of the repository at `address`; null while nothing is. */
export function repositoryLook(address: string): RepositoryLook | null {
  return known.get(address)?.look ?? null;
}

/** Whether `address` is being asked for. */
export function isLooking(address: string): boolean {
  return known.get(address)?.at === 0;
}

/** Ask for those of `addresses` that nothing (recent) is known of; for all of them with `again`. */
export function lookAt(addresses: readonly string[], again = false): void {
  for (const address of addresses) {
    const now = known.get(address);
    if (now?.at === 0) continue;
    if (now && !again && Date.now() - now.at < (now.look?.problem === null ? GOOD_MS : BAD_MS)) continue;
    const all = known;
    keep(address, { look: now?.look ?? null, at: 0 });
    void projectRepositoryLook(address)
      .catch((err: unknown): RepositoryLook => ({ access: null, branches: [], base: null, problem: errorText(err) }))
      .then((look) => {
        if (all === known) keep(address, { look, at: Date.now() });
      });
  }
}

/** For tests: nothing is known. */
export function forgetLooks(): void {
  known = new Map();
}

/** Re-renders `host` when an answer arrives: `new RepositoryLooks(this)`. */
export class RepositoryLooks implements ReactiveController {
  private readonly tell: () => void;

  constructor(host: ReactiveControllerHost) {
    this.tell = () => host.requestUpdate();
    host.addController(this);
  }

  hostConnected(): void {
    listeners.add(this.tell);
  }

  hostDisconnected(): void {
    listeners.delete(this.tell);
  }
}
