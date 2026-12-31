import { css, html, nothing } from "lit";
import "@nanosandbox/ui/button";
import "@nanosandbox/ui/progress";
import { CHECK_FAILED_TEXT, REFRESH_FAILED_TEXT, type RowAction } from "../mcp-check";
import type { McpEntry } from "../ipc/bindings/McpEntry";

/** What a row's action does (the picker and the MCP page wire them). */
export interface RowActionHandlers {
  connect: () => void;
  /** Cancel connecting (the sign-in under way). */
  cancel?: () => void;
  /** `key`: the header to focus (null: the first). */
  addToken: (key: string | null) => void;
  disconnect?: () => void;
  checkAgain?: () => void;
  /** Try the refresh of a kept sign-in again ("Couldn't refresh"). */
  retry?: () => void;
}

function status(text: string, label: string) {
  return html`<span class="act-status" role="status" aria-label=${label}
    ><nsb-progress circular plain size="16" aria-hidden="true"></nsb-progress><span aria-hidden="true">${text}</span></span
  >`;
}

/**
 * The end of an MCP server's row (sketch 3h, 5m): one plain accent action
 * (the kit button's `text` variant) — Connect, Reconnect, Add token, Check
 * again, Try again beside "Couldn't refresh", or on the page Disconnect
 * beside "Connected" (shown on hover or
 * focus) — or "Checking" / "Connecting" with a spinner (status);
 * "Connecting" has **Cancel** beside it (`cancel` given). Each
 * action's accessible name names the server. Style with
 * {@link rowActionStyles}.
 */
export function renderRowAction(entry: McpEntry, action: RowAction, on: RowActionHandlers) {
  const n = entry.name;
  switch (action.kind) {
    case "none":
      return nothing;
    case "checking":
      return html`<span class="act">${status("Checking", `Checking ${n}`)}</span>`;
    case "connecting":
      return html`<span class="act"
        >${status("Connecting", `Connecting ${n}`)}${on.cancel
          ? html`<nsb-button class="act-btn cancel" size="sm" variant="text" label="Cancel connecting ${n}" @click=${on.cancel}>Cancel</nsb-button>`
          : nothing}</span
      >`;
    case "connect":
    case "reconnect": {
      const word = action.kind === "connect" ? "Connect" : "Reconnect";
      return html`<span class="act"
        ><nsb-button
          class="act-btn connect"
          size="sm"
          variant="text"
          label="${word} ${n}"
          title=${action.disabled ? action.reason : nothing}
          ?disabled=${action.disabled}
          @click=${on.connect}
          >${word}</nsb-button
        ></span
      >`;
    }
    case "add-token":
      return html`<span class="act"
        ><nsb-button
          class="act-btn add-token"
          size="sm"
          variant="text"
          label=${action.reason ? `Add token for ${n}: ${action.reason}` : `Add token for ${n}`}
          title=${action.reason || nothing}
          @click=${() => on.addToken(action.key)}
          >Add token</nsb-button
        ></span
      >`;
    case "connected":
      return html`<span class="act connected"
        ><span class="act-note">Connected</span
        ><nsb-button class="act-btn disconnect" size="sm" variant="text" label="Disconnect ${n}" @click=${() => on.disconnect?.()}>Disconnect</nsb-button></span
      >`;
    case "unknown":
      return html`<span class="act"
        ><span class="act-note" title=${action.detail || nothing}>${CHECK_FAILED_TEXT}</span
        ><nsb-button class="act-btn check-again" size="sm" variant="text" label="Check ${n} again" @click=${() => on.checkAgain?.()}>Check again</nsb-button></span
      >`;
    case "retry":
      return html`<span class="act"
        ><span class="act-note" title=${action.detail || nothing}>${REFRESH_FAILED_TEXT}</span
        ><nsb-button class="act-btn retry" size="sm" variant="text" label="Try refreshing ${n} again" @click=${() => on.retry?.()}>Try again</nsb-button></span
      >`;
  }
}

export const rowActionStyles = css`
  .act {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    flex: none;
    white-space: nowrap;
    font-size: var(--fs-xs);
    color: var(--text-muted);
  }
  .act-status {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    min-height: 22px;
    padding: 0 6px;
  }
  .act-status nsb-progress {
    flex: none;
  }
  .act-note {
    padding: 0 2px 0 6px;
  }
  /* "Connected": Disconnect shows on hover or keyboard focus (its place kept, so nothing moves). */
  .connected .disconnect {
    opacity: 0;
    transition: opacity var(--motion-fast) var(--ease-standard);
  }
  :is(tr, .it):hover .connected .disconnect,
  .connected:focus-within .disconnect {
    opacity: 1;
  }
`;
