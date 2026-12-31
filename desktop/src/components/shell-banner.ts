import { css, html, nothing, type TemplateResult } from "lit";
import { majorMinor } from "../format";
import "@nanosandbox/ui/button";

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

export interface BannerAction {
  label: string;
  run: () => void;
  disabled?: boolean;
}

/**
 * An error banner: `prefix: summary` on one line, a "Details" disclosure with
 * the full message when the summary leaves something out, and its action
 * buttons (Retry; Restart runtime, Repair installation) at the right end.
 */
export function errorBanner(prefix: string | null, message: string, actions: BannerAction | BannerAction[]): TemplateResult {
  return banner("err", prefix, message, actions);
}

/** A warning banner (amber) with the same layout and actions. */
export function warnBanner(message: string, actions: BannerAction | BannerAction[]): TemplateResult {
  return banner("warn", null, message, actions);
}

function banner(tone: "err" | "warn", prefix: string | null, message: string, actions: BannerAction | BannerAction[]): TemplateResult {
  const { summary, details } = splitMessage(message);
  const list = Array.isArray(actions) ? actions : [actions];
  return html`<div class="banner ${tone}" role="alert">
    <span class="msg">${prefix ? `${prefix}: ` : ""}${summary}</span>
    ${details === null ? nothing : html`<details><summary>Details</summary><pre>${details}</pre></details>`}
    <span class="actions">
      ${list.map((a) => html`<nsb-button variant="ghost" size="sm" ?disabled=${a.disabled ?? false} @click=${a.run}>${a.label}</nsb-button>`)}
    </span>
  </div>`;
}

/**
 * The message for a runtime that needs attention: its reason, and the
 * helper's own last log line under Details when it adds something.
 */
export function attentionMessage(reason: string, logLine: string | null): string {
  return logLine && !reason.includes(logLine) ? `${reason}\nHelper log: ${logLine}` : reason;
}

/** The shell's banner row (warnings and errors under the title bar). */
export const bannerStyles = css`
  .banner {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 6px 12px;
    margin: 0 14px 12px;
    padding: 9px 10px 9px 16px;
    font-size: var(--fs-sm);
    border: 1px solid transparent;
    border-radius: var(--radius-md);
  }
  .banner.warn {
    border-color: rgba(var(--warn-rgb), 0.45);
    background: rgba(var(--warn-rgb), 0.12);
    color: var(--text);
  }
  .banner.err {
    border-color: rgba(var(--err-rgb), 0.5);
    background: rgba(var(--err-rgb), 0.12);
    color: var(--text);
  }
  .banner .msg {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .banner .actions {
    display: flex;
    gap: 6px;
    margin-left: auto;
  }
  .banner details {
    color: var(--text-subtle);
  }
  .banner details summary {
    cursor: pointer;
    font-size: var(--fs-sm);
  }
  .banner details[open] {
    order: 1;
    flex-basis: 100%;
  }
  .banner pre {
    margin: 6px 0 0;
    padding: 8px 10px;
    border-radius: var(--radius-sm);
    background: var(--bg-input);
    font: var(--fs-xs)/1.5 var(--mono);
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
