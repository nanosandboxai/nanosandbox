import { css, html, nothing, type TemplateResult } from "lit";
import { majorMinor } from "../format";

/** The longest summary a banner shows on its one line. */
export const SUMMARY_MAX = 160;

/**
 * Split an error message for a banner: the summary is its first line (cut to
 * {@link SUMMARY_MAX} characters); `details` is the whole message when there
 * is more than that (the app's start-up errors put paths on further lines),
 * else null.
 */
export function splitMessage(message: string): { summary: string; details: string | null } {
  const full = message.trim();
  const first = full.split("\n", 1)[0].trim();
  const summary = first.length > SUMMARY_MAX ? `${first.slice(0, SUMMARY_MAX - 1).trimEnd()}…` : first;
  return { summary, details: summary === full ? null : full };
}

/**
 * An error banner: `prefix: summary` on one line, a "Details" disclosure with
 * the full message when the summary leaves something out, and one action
 * button (Retry, Dismiss) at the right end.
 */
export function errorBanner(prefix: string | null, message: string, action: { label: string; run: () => void }): TemplateResult {
  const { summary, details } = splitMessage(message);
  return html`<div class="banner err" role="alert">
    <span class="msg">${prefix ? `${prefix}: ` : ""}${summary}</span>
    ${details === null ? nothing : html`<details><summary>Details</summary><pre>${details}</pre></details>`}
    <button class="btn ghost" @click=${action.run}>${action.label}</button>
  </div>`;
}

/** The shell's banner row (warnings and errors under the title bar). */
export const bannerStyles = css`
  .banner {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 6px 12px;
    padding: 8px 14px;
    font-size: 12.5px;
    border-bottom: 1px solid var(--border-subtle);
  }
  .banner.warn {
    background: rgba(252, 211, 77, 0.1);
    color: var(--warn);
  }
  .banner.err {
    background: rgba(241, 76, 76, 0.1);
    color: var(--err);
  }
  .banner .msg {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .banner .btn {
    margin-left: auto;
  }
  .banner details {
    color: var(--text-subtle);
  }
  .banner details summary {
    cursor: pointer;
    font-size: 12px;
  }
  .banner details[open] {
    order: 1;
    flex-basis: 100%;
  }
  .banner pre {
    margin: 6px 0 0;
    padding: 8px 10px;
    border-radius: 6px;
    background: var(--bg-input);
    font: 11.5px/1.5 var(--mono);
    white-space: pre-wrap;
    overflow-wrap: anywhere;
    user-select: text;
    -webkit-user-select: text;
  }
`;

/** Banner text for a helper outside protocol 1.x (version unknown → omitted). */
export function incompatibleMessage(runtimeVersion: string | null): string {
  const which = runtimeVersion ? `Runtime ${majorMinor(runtimeVersion)}` : "The running runtime";
  return `${which} is incompatible with this app (needs protocol 1.x). Update Nanosandbox.`;
}
