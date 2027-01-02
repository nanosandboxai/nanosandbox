import { LitElement, css, html, nothing } from "lit";
import { notify } from "../notices";
import { errorText, notifyError } from "../errors";
import { boxSizing } from "../styles/shared";
import { snapshotCreate, snapshotFork, snapshotList, snapshotRemove, snapshotRestore } from "../ipc/client";
import type { SandboxRow } from "../ipc/bindings/SandboxRow";
import type { SnapshotRow } from "../ipc/bindings/SnapshotRow";
import { ago } from "../format";
import { drawerStyles } from "./drawer.styles";
import { blocked, busyReason, snapshotted } from "../sandboxes";
import { barIcon } from "./icons";
import { requestConfirm } from "./confirm-dialog";

/** Short form of a snapshot id for the table. */
export function shortId(id: string): string {
  return id.length > 12 ? `${id.slice(0, 12)}…` : id;
}

/**
 * Drawer Snapshots tab: the sandbox's snapshots with Restore (sandbox must be
 * stopped), Fork (into a new stopped sandbox) and delete; Snapshot now.
 * Restore and delete ask for confirmation first.
 */
export class NsbDrawerSnapshots extends LitElement {
  static properties = {
    sandbox: {},
    state: {},
    now: { type: Number },
    rows: { state: true },
    error: { state: true },
    busy: { state: true }
  };

  sandbox = "";
  state: SandboxRow["state"] = "running";
  now = Date.now();
  rows: SnapshotRow[] = [];
  error: string | null = null;
  busy = false;

  static styles = css`
    ${boxSizing}
    ${drawerStyles}
    :host {
      display: flex;
      flex-direction: column;
      gap: 8px;
      min-height: 0;
    }
    .rowact {
      gap: 10px;
    }
  `;

  connectedCallback(): void {
    super.connectedCallback();
    void this.load();
  }

  protected willUpdate(changed: Map<PropertyKey, unknown>): void {
    if (changed.has("sandbox") && changed.get("sandbox") !== undefined && this.isConnected) {
      void this.load();
    }
  }

  async load(): Promise<void> {
    try {
      this.rows = await snapshotList(this.sandbox);
      this.error = null;
    } catch (err) {
      this.error = errorText(err);
    }
  }

  /** Run `fn`, notify its outcome (`doing` titles a failure) and reload the list. */
  private async act(doing: string, fn: () => Promise<string>): Promise<void> {
    this.busy = true;
    try {
      notify({ tone: "success", title: await fn(), source: "drawer-snapshots" });
    } catch (err) {
      notifyError(doing, err, { source: "drawer-snapshots" });
    } finally {
      this.busy = false;
    }
    await this.load();
  }

  private snapshotNow(): void {
    void this.act(`Could not snapshot ${this.sandbox}`, async () => `Snapshot ${shortId((await snapshotCreate(this.sandbox)).id)} created`);
  }

  private restore(s: SnapshotRow): void {
    requestConfirm(this, {
      title: `Restore ${this.sandbox}?`,
      body: `Its state is replaced by snapshot ${shortId(s.id)}. Changes since then are lost; this cannot be undone.`,
      label: "Restore",
      run: () =>
        this.act(`Could not restore ${this.sandbox}`, async () => {
          await snapshotRestore(s.id, this.sandbox);
          return `Restored ${this.sandbox} from ${shortId(s.id)}`;
        })
    });
  }

  private fork(s: SnapshotRow): void {
    void this.act(`Could not fork ${shortId(s.id)}`, async () => `Forked into ${await snapshotFork(s.id, this.sandbox)} (stopped)`);
  }

  private removeSnapshot(s: SnapshotRow): void {
    requestConfirm(this, {
      title: `Delete snapshot ${shortId(s.id)}?`,
      body: "The snapshot is deleted. This cannot be undone.",
      label: "Delete",
      run: () =>
        this.act(`Could not delete snapshot ${shortId(s.id)}`, async () => {
          await snapshotRemove(s.id);
          return `Deleted snapshot ${shortId(s.id)}`;
        })
    });
  }

  render() {
    const live = this.state !== "stopped" && this.state !== "error";
    // Its files change under a stop or restart: no snapshot of it meanwhile.
    // Nor of a paused one: its guest can't write out what it holds in memory.
    const row = { name: this.sandbox, state: this.state, overdue: false };
    const busy = snapshotted(row) ? blocked("pause", row) : this.state === "paused" ? blocked("guest", row) : busyReason(row);
    return html`
      <div class="bar">
        <span>${this.rows.length} snapshot${this.rows.length === 1 ? "" : "s"}</span>
        <span class="r"><button class="btn" ?disabled=${this.busy || busy !== null} title=${busy ?? nothing} @click=${() => this.snapshotNow()}>Snapshot now</button></span>
      </div>
      ${this.error ? html`<div class="notice" role="alert">${this.error}</div>` : nothing}
      ${this.rows.length === 0
        ? html`<div class="empty">No snapshots of ${this.sandbox} yet.</div>`
        : html`<table>
            <thead><tr><th>Snapshot</th><th>Created</th><th>Image</th><th></th></tr></thead>
            <tbody>
              ${this.rows.map(
                (s) => html`<tr>
                  <td><span class="mono" title=${s.id}>${shortId(s.id)}</span></td>
                  <td>${ago(s.created_at_ms, this.now) ?? "—"}</td>
                  <td class=${s.image ? "" : "muted"}>${s.image ?? "—"}</td>
                  <td>
                    <span class="rowact">
                      <button
                        ?disabled=${live || this.busy}
                        title=${live ? `Stop ${this.sandbox} to restore a snapshot into it` : `Restore ${this.sandbox} from this snapshot`}
                        @click=${() => this.restore(s)}
                      >
                        Restore
                      </button>
                      <button ?disabled=${this.busy} title="Fork into a new sandbox" @click=${() => this.fork(s)}>Fork</button>
                      <button ?disabled=${this.busy} aria-label="Delete snapshot ${s.id}" title="Delete" class="ib" @click=${() => this.removeSnapshot(s)}>${barIcon("trash")}</button>
                    </span>
                  </td>
                </tr>`
              )}
            </tbody>
          </table>`}
    `;
  }
}

customElements.define("nsb-drawer-snapshots", NsbDrawerSnapshots);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-drawer-snapshots": NsbDrawerSnapshots;
  }
}
