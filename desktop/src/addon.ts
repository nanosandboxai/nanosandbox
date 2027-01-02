// The app's add-on, if it has one (docs/desktop-addons.md): it sends what to
// show as data, the app draws it, and what the person chooses goes back.
// Without an add-on nothing here shows.
import type { UnlistenFn } from "@tauri-apps/api/event";
import type { MenuEntry } from "@nanosandbox/ui/menu";
import type { AddOnDialog } from "./ipc/bindings/AddOnDialog";
import type { AddOnNotice } from "./ipc/bindings/AddOnNotice";
import type { AddOnView } from "./ipc/bindings/AddOnView";
import { addonChoose, addonFocus, addonView, onAddOn, onAddOnNotice, toApiError } from "./ipc/client";
import { BAR_ICONS, kitIcon, type BarIconName } from "./components/icons";
import { notifyError } from "./errors";
import { notify } from "./notices";

/** An add-on's items among the app's own menu values. */
const PREFIX = "addon:";

/** Who the add-on says is signed in, or null. */
export function person(view: AddOnView | null): string | null {
  return view?.account?.name.trim() || null;
}

/** The letter in the account button's circle. */
export function initial(name: string): string {
  return [...name][0].toLocaleUpperCase();
}

function isIcon(name: string | null): name is BarIconName {
  return name !== null && Object.hasOwn(BAR_ICONS, name);
}

/** The account menu's lines of the add-on: none without one. */
export function addonMenu(view: AddOnView | null): MenuEntry[] {
  if (!view?.menu.length) return [];
  return [
    { separator: true },
    ...view.menu.map((l): MenuEntry =>
      l.item === null
        ? { heading: l.label }
        : { value: PREFIX + l.item, label: l.label, icon: isIcon(l.icon) ? kitIcon(l.icon) : undefined, disabled: l.off !== null, title: l.off ?? undefined }
    )
  ];
}

/** The add-on's item behind a menu value, or null for one of the app's own. */
export function chosenItem(value: string): string | null {
  return value.startsWith(PREFIX) ? value.slice(PREFIX.length) : null;
}

/** Follows the add-on and calls `changed` when it shows something else. */
export class AddOn {
  view: AddOnView | null = null;
  /** The dialog the person closed, until the add-on shows another. */
  private closed: string | null = null;
  private unlisten: UnlistenFn[] = [];
  /** An event came: the first read is older. */
  private heard = false;

  constructor(private readonly changed: () => void) {}

  async start(focused: boolean): Promise<void> {
    try {
      this.unlisten.push(
        await onAddOn((view) => {
          this.heard = true;
          this.show(view);
        }),
        await onAddOnNotice((n) => this.notice(n))
      );
      this.focus(focused);
      const view = await addonView();
      if (!this.heard) this.show(view);
    } catch (err) {
      console.info(`nanosb: add-on not read: ${toApiError(err).message}`);
    }
  }

  stop(): void {
    for (const off of this.unlisten) off();
    this.unlisten = [];
  }

  private show(view: AddOnView | null): void {
    this.view = view;
    if (JSON.stringify(view?.dialog ?? null) !== this.closed) this.closed = null;
    this.changed();
  }

  /** The dialog on screen. The person can always close it, whatever the add-on does. */
  get dialog(): AddOnDialog | null {
    const dialog = this.view?.dialog ?? null;
    return dialog && this.closed !== JSON.stringify(dialog) ? dialog : null;
  }

  closeDialog(): void {
    const dialog = this.dialog;
    if (!dialog) return;
    this.closed = JSON.stringify(dialog);
    this.changed();
    if (dialog.close) this.choose(dialog.close);
  }

  private notice(n: AddOnNotice): void {
    notify({ tone: n.tone, title: n.title, detail: n.detail ?? undefined, subject: n.name, source: "addon" });
  }

  /** The window got or lost the focus. */
  focus(on: boolean): void {
    addonFocus(on).catch((err: unknown) => console.info(`nanosb: add-on not told: ${toApiError(err).message}`));
  }

  choose(item: string): void {
    addonChoose(item).catch((err: unknown) => notifyError("Could not do this", err, { source: "addon" }));
  }
}
