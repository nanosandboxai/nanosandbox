/**
 * The kit gallery (`npm run dev`, then /gallery.html): every component in
 * every state from desktop/design/sketches/ui-kit.html (01–09), with a theme and a
 * reduced-motion toggle. A design reference page, never app data.
 */
import { html, nothing, render, svg, type SVGTemplateResult, type TemplateResult } from "lit";
import "./src/tokens.css";
import { toast } from "./src/index";
import type { NsbButton } from "./src/button";
import type { NsbDialog } from "./src/dialog";
import type { MenuEntry } from "./src/menu";
import type { NsbProgress } from "./src/progress";
import "./src/step";
import type { NsbSheet } from "./src/sheet";
import type { StatusTone } from "./src/status-dot";
import type { TableColumn, TableRow } from "./src/table";
import type { TabItem } from "./src/tabs";
import type { SelectOption } from "./src/select";
import type { ComboboxOption } from "./src/combobox";

const root = document.documentElement;

/* ---------- gallery glyphs (monochrome, 24 grid, from ui-kit.html) ---------- */
const g = (body: SVGTemplateResult, slot?: string) =>
  svg`<svg class="g-i" viewBox="0 0 24 24" slot=${slot ?? nothing} aria-hidden="true" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round">${body}</svg>`;
const I = {
  plus: (slot?: string) => g(svg`<path d="M12 5v14M5 12h14"/>`, slot),
  chev: (slot?: string) => g(svg`<path d="m6 9 6 6 6-6"/>`, slot),
  search: (slot?: string) => g(svg`<circle cx="11" cy="11" r="7"/><path d="m20 20-3.5-3.5"/>`, slot),
  refresh: (slot?: string) => g(svg`<path d="M20 12a8 8 0 1 1-2.3-5.7L20 8.5"/><path d="M20 4v4.5h-4.5"/>`, slot),
  copy: (slot?: string) => g(svg`<rect x="9" y="9" width="11" height="11" rx="2"/><path d="M5 15V6a2 2 0 0 1 2-2h8"/>`, slot),
  more: (slot?: string) => g(svg`<circle cx="5.5" cy="12" r="1"/><circle cx="12" cy="12" r="1"/><circle cx="18.5" cy="12" r="1"/>`, slot),
  camera: (slot?: string) => g(svg`<path d="M4 8h3l2-3h6l2 3h3v11H4z"/><circle cx="12" cy="13" r="3.5"/>`, slot),
  terminal: (slot?: string) => g(svg`<rect x="3" y="4" width="18" height="16" rx="2"/><path d="m7 9 3 3-3 3M13 15h4"/>`, slot),
  key: (slot?: string) => g(svg`<circle cx="8" cy="15" r="4"/><path d="m11 12 9-9M17 6l3 3"/>`, slot),
  box: (slot?: string) => g(svg`<path d="M21 8 12 3 3 8v8l9 5 9-5z"/><path d="M3 8l9 5 9-5M12 13v8"/>`, slot),
  moon: (slot?: string) => g(svg`<path d="M20 14.5A8 8 0 1 1 9.5 4a6.5 6.5 0 0 0 10.5 10.5z"/>`, slot),
  sun: (slot?: string) =>
    g(svg`<circle cx="12" cy="12" r="4"/><path d="M12 2.5v2M12 19.5v2M4.6 4.6 6 6M18 18l1.4 1.4M2.5 12h2M19.5 12h2M4.6 19.4 6 18M18 6l1.4-1.4"/>`, slot),
  play: (slot?: string) => g(svg`<path d="M7.5 5v14l11-7z"/>`, slot),
  folder: (slot?: string) => g(svg`<path d="M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z"/>`, slot),
  log: (slot?: string) => g(svg`<path d="M9 6h11M9 12h11M9 18h11M4.5 6h.01M4.5 12h.01M4.5 18h.01"/>`, slot),
  trash: (slot?: string) => g(svg`<path d="M4 7h16M10 11v6M14 11v6M6 7l1 13h10l1-13M9 7V4h6v3"/>`, slot),
  edit: (slot?: string) => g(svg`<path d="M4 20h4L19 9l-4-4L4 16z"/><path d="m13 7 4 4"/>`, slot),
  stop: (slot?: string) => g(svg`<rect x="6" y="6" width="12" height="12" rx="2"/>`, slot),
  bell: (slot?: string) => g(svg`<path d="M6 16v-5a6 6 0 0 1 12 0v5l1.5 2h-15z"/><path d="M10 21h4"/>`, slot),
  stack: (slot?: string) => g(svg`<rect x="3" y="8" width="13" height="13" rx="2"/><path d="M8 4h10a2 2 0 0 1 2 2v10"/>`, slot),
  layout: (slot?: string) => g(svg`<rect x="3" y="4" width="18" height="16" rx="2"/><path d="M3 9h18M9 9v11"/>`, slot),
  grid: (slot?: string) =>
    g(svg`<rect x="3" y="3" width="7.5" height="7.5" rx="1.5"/><rect x="13.5" y="3" width="7.5" height="7.5" rx="1.5"/><rect x="3" y="13.5" width="7.5" height="7.5" rx="1.5"/><rect x="13.5" y="13.5" width="7.5" height="7.5" rx="1.5"/>`, slot),
  layers: (slot?: string) => g(svg`<path d="m12 3 9 5-9 5-9-5z"/><path d="m3 13 9 5 9-5"/>`, slot),
  disk: (slot?: string) =>
    g(svg`<ellipse cx="12" cy="6" rx="8" ry="3"/><path d="M4 6v12c0 1.7 3.6 3 8 3s8-1.3 8-3V6M4 12c0 1.7 3.6 3 8 3s8-1.3 8-3"/>`, slot),
  info: (slot?: string) => g(svg`<circle cx="12" cy="12" r="9"/><path d="M12 11v5M12 8h.01"/>`, slot),
  gear: (slot?: string) =>
    g(svg`<circle cx="12" cy="12" r="3"/><path d="M12 2.5v3M12 18.5v3M2.5 12h3M18.5 12h3M5.3 5.3l2.1 2.1M16.6 16.6l2.1 2.1M5.3 18.7l2.1-2.1M16.6 7.4l2.1-2.1"/>`, slot)
};

/* ---------- theme + reduced motion ---------- */
type Theme = "dark" | "light" | "system";
const store = {
  get(k: string): string | null {
    try {
      return localStorage.getItem(k);
    } catch (err) {
      console.debug("gallery: no localStorage", err);
      return null;
    }
  },
  set(k: string, v: string): void {
    try {
      localStorage.setItem(k, v);
    } catch (err) {
      console.debug("gallery: no localStorage", err);
    }
  }
};
const savedTheme = store.get("nsb-ui-theme");
let theme: Theme = savedTheme === "light" || savedTheme === "system" ? savedTheme : "dark";
let reduce = store.get("nsb-ui-motion") === "reduce";

function applyPrefs(): void {
  root.dataset.theme = theme;
  if (reduce) root.dataset.motion = "reduce";
  else delete root.dataset.motion;
  const note = document.getElementById("motion-note");
  if (note) note.textContent = motionNote();
}

/* ---------- 01 · foundations data ---------- */
const ROLES: [string, [string, string][]][] = [
  ["Surfaces", [["--bg-app", "Window and page"], ["--bg-header", "Title bar, rail, pane heads"], ["--bg-surface", "Cards, nav, popovers, sheets"], ["--bg-elevated", "Raised controls, toasts"], ["--bg-input", "Fields"], ["--bg-term", "Terminal"]]],
  ["Content", [["--text", "Primary text"], ["--text-subtle", "Labels, secondary text"], ["--text-muted", "Help, captions, idle icons"], ["--on-accent", "Text on filled accent"]]],
  ["Accent", [["--accent", "Primary action, current place"], ["--accent-ink", "Accent text on a tint"], ["--accent-2", "Info, branches, env sources"], ["--focus-ring", "The focus ring"]]],
  ["Status", [["--ok", "Running, saved"], ["--warn", "Starting, degraded"], ["--err", "Failed, destructive"], ["--idle", "Stopped"]]],
  ["Lines & scrim", [["--border", "Default outline"], ["--border-strong", "Hover outline"], ["--border-subtle", "Row hairlines"], ["--border-focus", "Focused field, open select"], ["--scrim", "Behind dialogs"], ["--tooltip-bg", "Tooltip"]]]
];
const TYPE: [string, string, string][] = [
  ["--type-title", "Sandboxes", "16 · 600 · 1.3"],
  ["--type-heading", "Remove sandbox?", "15 · 600 · 1.3"],
  ["--type-subhead", "Resources & policy", "13 · 600 · 1.4"],
  ["--type-body", "Keys agents use to reach providers.", "13 · 400 · 1.45"],
  ["--type-body-sm", "Default agent", "12.5 · 400 · 1.45"],
  ["--type-label", "New sandbox", "12 · 500 · 1.2"],
  ["--type-caption", "Blank uses each agent's value.", "11.5 · 400 · 1.4"],
  ["--type-overline", "SYSTEM", "10.5 · 600 · +.07em"],
  ["--type-mono", "ANTHROPIC_API_KEY", "Mono 11.5 · 400"],
  ["--type-term", "> cargo test -p nanosb-host", "Mono 12 · 1.55"]
];
const SPACING = [2, 4, 6, 8, 10, 12, 14, 16, 20, 24, 32];
const RADII: [string, string][] = [["xs", "chip, kbd"], ["sm", "button, field"], ["md", "menu, toast"], ["lg", "card"], ["xl", "dialog"], ["full", "switch"]];
const EASES: [string, string][] = [
  ["--ease-standard", "On-screen changes, indicators"],
  ["--ease-emphasized", "Dialogs and sheets entering"],
  ["--ease-decelerate", "Menus, toasts entering"],
  ["--ease-accelerate", "Anything leaving"]
];
const DURATIONS: [string, string][] = [
  ["--motion-fast", "state layers, leaving"],
  ["--motion-base", "menus, toasts, dialogs"],
  ["--motion-slow", "sheets, large surfaces"]
];

const token = (name: string) => getComputedStyle(root).getPropertyValue(name).trim();

/** Slide a dot across its track with a duration/easing read from the tokens. */
function play(track: Element | null, duration: string, easing: string): void {
  const dot = track?.querySelector("i");
  if (!track || !(dot instanceof HTMLElement) || typeof dot.animate !== "function") return;
  const dist = (track as HTMLElement).clientWidth - 20;
  const ms = parseFloat(duration) || 200;
  dot.getAnimations().forEach((a) => a.cancel());
  const frames = reduce
    ? [{ opacity: 0.2, transform: `translateX(${dist}px)` }, { opacity: 1, transform: `translateX(${dist}px)` }]
    : [{ transform: "translateX(0)" }, { transform: `translateX(${dist}px)` }];
  dot.animate(frames, { duration: reduce ? 120 : ms, easing: reduce ? "linear" : easing, fill: "forwards" });
}

function foundations(): TemplateResult {
  return html`<section class="g-sec" id="foundations">
    ${head("01", "Foundations", "The tokens every component reads. Components never hard-code a colour, size or duration.", ["ui/src/tokens.css"])}
    <div class="g-spec">
      <header><h3>Colour roles</h3><p>Dark is the default; light swaps the same roles. Swatches show the current theme.</p></header>
      <div class="g-body g-swatches">
        ${ROLES.map(
          ([group, rows]) => html`<div>
            <p class="g-ch" style="margin:0 0 6px">${group}</p>
            ${rows.map(
              ([name, use]) => html`<div class="g-sw" title=${name}>
                <i style="background:var(${name})"></i>
                <span><code>${name}</code> <span class="g-cap">· ${use}</span></span>
              </div>`
            )}
          </div>`
        )}
      </div>
    </div>
    <div class="g-cols">
      <div class="g-spec">
        <header><h3>Type scale</h3><p>Space Grotesk for UI, JetBrains Mono for ids, paths and keys.</p></header>
        <div class="g-body">
          ${TYPE.map(
            ([name, sample, spec]) => html`<div class="g-type">
              <code>${name}</code>
              <span style="font:var(${name});white-space:nowrap;overflow:hidden;text-overflow:ellipsis">${sample}</span>
              <span class="g-cap">${spec}</span>
            </div>`
          )}
        </div>
      </div>
      <div class="g-stack">
        <div class="g-spec">
          <header><h3>Spacing</h3><p>4 px grid, 2 px half-steps for dense controls.</p></header>
          <div class="g-body g-stack" style="gap:6px">
            ${SPACING.map((n) => html`<div class="g-bar"><code>--sp-${n}</code><i style="width:calc(var(--sp-${n}) * 4)"></i></div>`)}
          </div>
        </div>
        <div class="g-spec">
          <header><h3>Radii</h3></header>
          <div class="g-body g-tiles" style="grid-template-columns:repeat(6,minmax(0,1fr))">
            ${RADII.map(
              ([n, use]) => html`<div class="g-tile" style="height:56px;border-top-right-radius:min(var(--radius-${n}),28px)">
                <code>${n}</code><span>${use}</span>
              </div>`
            )}
          </div>
        </div>
      </div>
    </div>
    <div class="g-cols">
      <div class="g-spec">
        <header><h3>Elevation</h3><p>Borders first; shadows only for things that float.</p></header>
        <div class="g-body g-tiles">
          <div class="g-tile" style="background:var(--bg-app);box-shadow:var(--elevation-0)"><b>0 · flat</b><span>page, panes</span></div>
          <div class="g-tile" style="background:var(--bg-surface);box-shadow:var(--elevation-0)"><b>1 · surface</b><span>cards, nav</span></div>
          <div class="g-tile" style="background:var(--bg-surface);box-shadow:var(--elevation-2)"><b>2 · float</b><span>menus, toasts</span></div>
          <div class="g-tile" style="background:var(--bg-surface);box-shadow:var(--elevation-3)"><b>3 · modal</b><span>dialog, sheet</span></div>
        </div>
      </div>
      <div class="g-spec">
        <header><h3>State layers &amp; focus ring</h3><p>One overlay in the content colour, one ring.</p></header>
        <div class="g-body g-stack" style="gap:12px">
          ${["var(--text)", "var(--accent)"].map(
            (c) => html`<div class="g-tiles">
              ${[
                ["enabled", "0", "0%"],
                ["hover", "var(--state-hover)", "8%"],
                ["focus", "var(--state-focus)", "10% + ring"],
                ["pressed", "var(--state-pressed)", "12%"]
              ].map(
                ([n, o, label]) => html`<div
                  class="g-tile g-layer"
                  style="height:56px;color:${c};--o:${o};${n === "focus" ? "outline:var(--focus-ring-width) solid var(--focus-ring);outline-offset:var(--focus-ring-offset)" : ""}"
                >
                  <b>${n}</b><span>${label}</span>
                </div>`
              )}
            </div>`
          )}
          <span class="g-cap g-mono">ring: 2px solid --focus-ring, offset 2px, on :focus-visible only · disabled: 38% opacity, no layer</span>
        </div>
      </div>
    </div>
    <div class="g-spec" id="motion">
      <header>
        <h3>Motion tokens</h3><p>Material 3 standard set. Press play to see each curve; toggle Reduce motion to compare.</p>
      </header>
      <div class="g-body">
        ${EASES.map(
          ([name, use], i) => html`<div class="g-curve">
            <span><code>${name}</code><br /><span class="g-cap">${use}</span></span>
            <div class="g-track" id="ease-${i}"><i></i></div>
            <nsb-icon-button size="sm" label="Play ${name}" @click=${() => play(document.getElementById(`ease-${i}`), "600", token(name))}
              >${I.play()}</nsb-icon-button
            >
          </div>`
        )}
        ${DURATIONS.map(
          ([name, use], i) => html`<div class="g-curve">
            <span><code>${name}</code><br /><span class="g-cap">${use}</span></span>
            <div class="g-track" id="dur-${i}"><i></i></div>
            <nsb-icon-button size="sm" label="Play ${name}" @click=${() => play(document.getElementById(`dur-${i}`), token(name), token("--ease-standard"))}
              >${I.play()}</nsb-icon-button
            >
          </div>`
        )}
      </div>
    </div>
  </section>`;
}

/* ---------- 02 · actions ---------- */
const VARIANTS = [
  ["filled", "Create"],
  ["tonal", "Snapshot"],
  ["outline", "Edit"],
  ["ghost", "Cancel"],
  ["text", "Connect"],
  ["danger", "Remove"]
] as const;
const STATES = ["Default", "Hover", "Focus", "Pressed", "Disabled", "Loading"] as const;
const forced = (s: string) => (s === "Hover" ? "hover" : s === "Focus" ? "focus" : s === "Pressed" ? "pressed" : nothing);

async function loadingDemo(e: Event): Promise<void> {
  const b = e.currentTarget as NsbButton;
  if (b.loading) return;
  b.loading = true;
  await new Promise((r) => setTimeout(r, 1600));
  b.loading = false;
}

function actions(): TemplateResult {
  return html`<section class="g-sec" id="actions">
    ${head("02", "Actions", "Things you press. One filled button per view; the rest step down.", ["nsb-button", "nsb-icon-button"])}
    <div class="g-spec">
      <header><h3>Button</h3><code>variant · size · icon · loading</code></header>
      <div class="g-body g-grid" style="--cols:6">
        <span></span>${STATES.map((s) => html`<span class="g-ch">${s}</span>`)}
        ${VARIANTS.map(
          ([v, label]) => html`<span class="g-cap g-mono">${v}</span>${STATES.map(
              (s) => html`<span
                ><nsb-button variant=${v} data-state=${forced(s)} ?disabled=${s === "Disabled"} ?loading=${s === "Loading"}
                  >${label}</nsb-button
                ></span
              >`
            )}`
        )}
        <span class="g-cap g-mono">danger solid</span>
        <span><nsb-button variant="danger" solid>Remove sandbox</nsb-button></span>
        <span class="g-cap" style="grid-column:span 5">Only the confirm button of a destructive dialog.</span>
      </div>
    </div>
    <div class="g-cols">
      <div class="g-spec">
        <header><h3>Sizes &amp; content</h3><p>md 28 px · sm 22 px</p></header>
        <div class="g-body g-stack">
          <div class="g-flex">
            <span class="g-cap g-mono" style="width:30px">md</span>
            <nsb-button variant="filled">${I.plus("icon")}New sandbox</nsb-button>
            <nsb-button variant="outline">More ${I.chev()}</nsb-button>
            <nsb-button variant="ghost" kbd="⌘K">${I.search("icon")}Search</nsb-button>
            <nsb-button variant="outline" icon-only label="Refresh">${I.refresh()}</nsb-button>
          </div>
          <div class="g-flex">
            <span class="g-cap g-mono" style="width:30px">sm</span>
            <nsb-button variant="filled" size="sm">${I.plus("icon")}Set key</nsb-button>
            <nsb-button variant="outline" size="sm">Edit</nsb-button>
            <nsb-button variant="ghost" size="sm">${I.copy("icon")}Copy</nsb-button>
            <nsb-button variant="danger" size="sm">Remove</nsb-button>
            <nsb-button variant="outline" size="sm" icon-only label="More">${I.more()}</nsb-button>
          </div>
          <div class="g-flex">
            <span class="g-cap g-mono" style="width:30px">live</span>
            <nsb-button variant="filled" @click=${loadingDemo}>${I.camera("icon")}Take snapshot</nsb-button>
            <span class="g-cap">Click: loading for 1.6 s, width stays put.</span>
          </div>
        </div>
      </div>
      <div class="g-spec">
        <header><h3>Icon button</h3><p>Always has a tooltip and an aria-label.</p></header>
        <div class="g-body g-grid" style="--cols:5">
          <span></span>${STATES.slice(0, 5).map((s) => html`<span class="g-ch">${s}</span>`)}
          ${(["ghost", "outline", "selected"] as const).map(
            (row) => html`<span class="g-cap g-mono">${row}</span>${STATES.slice(0, 5).map(
                (s) => html`<span
                  ><nsb-icon-button
                    label="Terminal"
                    variant=${row === "outline" ? "outline" : "ghost"}
                    ?selected=${row === "selected"}
                    data-state=${forced(s)}
                    ?disabled=${s === "Disabled"}
                    >${I.terminal()}</nsb-icon-button
                  ></span
                >`
              )}`
          )}
        </div>
      </div>
    </div>
  </section>`;
}

/* ---------- 03 · inputs ---------- */
const AGENTS: SelectOption[] = [
  { value: "claude", label: "Claude Code", meta: "claude-opus-4" },
  { value: "codex", label: "Codex", meta: "gpt-5" },
  { value: "goose", label: "Goose", meta: "agent default" },
  { value: "opencode", label: "OpenCode", meta: "agent default" },
  { value: "aider", label: "Aider", meta: "agent default" },
  { value: "gemini", label: "Gemini CLI", meta: "no key", disabled: true }
];
const MODELS: ComboboxOption[] = [
  { value: "claude-opus-4" },
  { value: "claude-sonnet-4-5-20250929" },
  { value: "anthropic/claude-3-7-sonnet-20250219-thinking-extended" },
  { value: "claude-haiku-4-5", detail: "fast" },
  { value: "gpt-5" }
];

const LAYOUTS = [
  { value: "tabs", label: "Tabs" },
  { value: "grid", label: "Grid" },
  { value: "zoom", label: "Zoom" }
];
const FIELD_STATES = ["Default", "Hover", "Focus", "Disabled", "Error"] as const;
const TOGGLE_STATES = ["Default", "Hover", "Focus", "Disabled"] as const;

function inputs(): TemplateResult {
  return html`<section class="g-sec" id="inputs">
    ${head("03", "Inputs", "Things you change. 28 px high, the same field surface everywhere.", [
      "nsb-text-field",
      "nsb-select",
      "nsb-combobox",
      "nsb-switch",
      "nsb-checkbox",
      "nsb-segmented",
      "nsb-slider",
      "nsb-shortcut-field"
    ])}
    <div class="g-spec">
      <header><h3>Text field</h3><code>text · password · number · search · prefix/suffix · error · kind</code></header>
      <div class="g-body g-stack" style="gap:22px">
        <div class="g-grid" style="--cols:5;grid-template-columns:repeat(5,minmax(0,1fr))">
          ${FIELD_STATES.map((s) => html`<span class="g-ch">${s}</span>`)}
          ${FIELD_STATES.map(
            (s) => html`<nsb-text-field
              style="width:100%"
              label="Sandbox name"
              placeholder=${s === "Default" ? "sandbox name" : nothing}
              value=${s === "Default" ? "" : s === "Error" ? "API Refactor" : "api-refactor"}
              help=${s === "Disabled" ? "Set by sandbox.yml" : "Lowercase, dashes."}
              error=${s === "Error" ? "Use a-z, 0-9 and dashes." : nothing}
              data-state=${s === "Hover" ? "hover" : s === "Focus" ? "focus" : nothing}
              ?disabled=${s === "Disabled"}
            ></nsb-text-field>`
          )}
        </div>
        <div class="g-grid" style="--cols:4;grid-template-columns:repeat(4,minmax(0,1fr))">
          <span class="g-ch">Password, with reveal</span><span class="g-ch">Number, suffix + stepper</span><span class="g-ch">Prefix + suffix</span
          ><span class="g-ch">Search</span>
          <nsb-text-field style="width:100%" type="password" mono label="API key" value="sk-ant-api03-demo" help="Stored encrypted by Nanosandbox."
            >${I.key("prefix")}</nsb-text-field
          >
          <nsb-text-field style="width:100%" type="number" label="Memory" value="4" min="1" max="32" help="1 – 32 GB"
            ><span slot="suffix">GB</span></nsb-text-field
          >
          <nsb-text-field style="width:100%" mono label="Branch" value="a3f9c1" help="Branch for the clone."
            ><span slot="prefix">nanosb/</span><span slot="suffix">.git</span></nsb-text-field
          >
          <nsb-text-field style="width:100%" type="search" label="Find a setting" placeholder="Find a setting"
            ><span slot="suffix" class="g-kbd">/</span></nsb-text-field
          >
        </div>
        <div class="g-grid" style="--cols:4;grid-template-columns:repeat(4,minmax(0,1fr))">
          <span class="g-ch">kind="integer", out of range</span><span class="g-ch">kind="decimal", pasted text filtered</span
          ><span class="g-ch">kind="env-name"</span><span class="g-ch">kind="git-ref" + validate</span>
          <nsb-text-field style="width:100%" type="number" kind="integer" label="vCPUs" min="1" max="10" value="0" .touched=${true}
            ><span slot="suffix">vCPU</span></nsb-text-field
          >
          <nsb-text-field
            style="width:100%"
            type="number"
            kind="decimal"
            label="Memory"
            min="0.5"
            step="0.5"
            value="4"
            .note=${"Some characters were left out (digits and one . only)"}
            ><span slot="suffix">GB</span></nsb-text-field
          >
          <nsb-text-field style="width:100%" mono kind="env-name" label="Variable" value="1PASSWORD" .touched=${true}></nsb-text-field>
          <nsb-text-field
            style="width:100%"
            kind="git-ref"
            label="Branch"
            value="feat/.hidden"
            .validate=${(v: string) => (v.split("/").some((p) => p.startsWith(".")) ? "A part can't start with ." : "")}
            .touched=${true}
          ></nsb-text-field>
        </div>
        <div class="g-grid" style="--cols:1;grid-template-columns:minmax(0,1fr)">
          <span class="g-ch">Multiline</span>
          <nsb-text-field style="width:100%" multiline label="Prompt" placeholder="the task for the agent" help="Three rows; drag the corner for more."></nsb-text-field>
        </div>
      </div>
    </div>
    <div class="g-spec">
      <header><h3>Select</h3><p>A custom popover list: ↑ ↓ move, Home/End, type to jump, ↵ picks, Esc closes.</p></header>
      <div class="g-body g-stack" style="gap:20px">
        <div class="g-grid" style="--cols:4;grid-template-columns:repeat(4,minmax(0,1fr))">
          ${TOGGLE_STATES.map((s) => html`<span class="g-ch">${s}</span>`)}
          ${TOGGLE_STATES.map(
            (s) => html`<nsb-select
              style="width:100%"
              label="Agent"
              .options=${AGENTS}
              value="claude"
              data-state=${s === "Hover" ? "hover" : s === "Focus" ? "focus" : nothing}
              ?disabled=${s === "Disabled"}
            ></nsb-select>`
          )}
        </div>
        <div class="g-flex" style="align-items:flex-start;gap:24px">
          <div class="g-stack">
            <span class="g-ch">Open · keyboard highlight on “Codex”</span>
            <div style="min-height:252px">
              <nsb-select label="Agent" heading="Agents" hints data-state="open" .active=${1} .options=${AGENTS} value="claude" style="width:250px"></nsb-select>
            </div>
          </div>
        </div>
        <div class="g-flex">
          <span class="g-cap g-mono" style="width:60px">live</span>
          <nsb-select label="Agent" heading="Agents" hints .options=${AGENTS} value="claude" style="width:240px"></nsb-select>
          <span class="g-cap">Open it with a click, Space or ↓. Near the bottom of the window it opens upwards.</span>
        </div>
        <div class="g-flex" style="gap:16px;align-items:flex-end">
          <span class="g-cap g-mono" style="width:60px">variants</span>
          <nsb-select size="sm" label="Profile" style="width:130px" .options=${[{ value: "default", label: "default" }, { value: "strict", label: "strict" }]} value="default"></nsb-select>
          <nsb-select label="Agent" style="width:170px" .options=${AGENTS} value="claude">${I.box("icon")}</nsb-select>
          <nsb-select label="Model" mono style="width:160px" .options=${[{ value: "claude-opus-4", label: "claude-opus-4" }, { value: "claude-sonnet-4", label: "claude-sonnet-4" }]} value="claude-opus-4"></nsb-select>
          <nsb-select label="Model" style="width:180px" placeholder="Choose a model" error="Pick a model." .options=${AGENTS}></nsb-select>
        </div>
      </div>
    </div>
    <div class="g-spec">
      <header>
        <h3>Combobox</h3>
        <code>nsb-combobox · free text + suggestions</code>
        <p>Type anything; the list filters as you type. ↑ ↓ move, ↵ picks, Esc closes, Tab keeps what you typed.</p>
      </header>
      <div class="g-body g-stack" style="gap:20px">
        <div class="g-grid" style="--cols:4;grid-template-columns:repeat(4,minmax(0,1fr))">
          ${TOGGLE_STATES.map((s) => html`<span class="g-ch">${s}</span>`)}
          ${TOGGLE_STATES.map(
            (s) => html`<nsb-combobox
              style="width:100%"
              mono
              label="Model"
              placeholder="Agent default"
              .options=${MODELS}
              value=${s === "Default" ? "" : "claude-opus-4"}
              data-state=${s === "Hover" ? "hover" : s === "Focus" ? "focus" : nothing}
              ?disabled=${s === "Disabled"}
            ></nsb-combobox>`
          )}
        </div>
        <div class="g-flex" style="align-items:flex-start;gap:24px">
          <div class="g-stack">
            <span class="g-ch">Open · typed “claude” · highlight on the second</span>
            <div style="min-height:170px">
              <nsb-combobox label="Model" mono data-state="open" .typed=${true} .active=${1} .options=${MODELS} value="claude" style="width:300px"></nsb-combobox>
            </div>
          </div>
          <div class="g-stack">
            <span class="g-ch">No matches</span>
            <div style="min-height:80px">
              <nsb-combobox label="Model" mono data-state="open" .typed=${true} .options=${MODELS} value="zz-model" style="width:240px"></nsb-combobox>
            </div>
          </div>
          <div class="g-stack">
            <span class="g-ch">Error</span>
            <nsb-combobox label="Key name" mono .options=${[]} value="Not A Key" error="Use capital letters, digits and _." style="width:240px"></nsb-combobox>
          </div>
        </div>
        <div class="g-flex">
          <span class="g-cap g-mono" style="width:60px">live</span>
          <nsb-combobox label="Model" mono placeholder="Agent default" .options=${MODELS}></nsb-combobox>
          <span class="g-cap">Type to filter, or open it with ↓ or the chevron. Long values end in … with the full value as a tooltip.</span>
        </div>
      </div>
    </div>
    <div class="g-cols">
      <div class="g-spec">
        <header><h3>Switch</h3><p>Instant settings. role="switch"</p></header>
        <div class="g-body g-grid" style="--cols:4">
          <span></span>${TOGGLE_STATES.map((s) => html`<span class="g-ch">${s}</span>`)}
          ${[false, true].map(
            (on) => html`<span class="g-cap g-mono">${on ? "on" : "off"}</span>${TOGGLE_STATES.map(
                (s) => html`<span
                  ><nsb-switch label="Switch ${on ? "on" : "off"}" ?checked=${on} data-state=${forced(s)} ?disabled=${s === "Disabled"}></nsb-switch
                ></span>`
              )}`
          )}
        </div>
      </div>
      <div class="g-spec">
        <header><h3>Checkbox</h3><p>Lists, tables, dialogs.</p></header>
        <div class="g-body g-grid" style="--cols:4">
          <span></span>${TOGGLE_STATES.map((s) => html`<span class="g-ch">${s}</span>`)}
          ${(["off", "on", "mixed", "error"] as const).map(
            (row) => html`<span class="g-cap g-mono">${row}</span>${TOGGLE_STATES.map(
                (s) => html`<span
                  ><nsb-checkbox
                    label="Checkbox ${row}"
                    ?checked=${row === "on"}
                    ?indeterminate=${row === "mixed"}
                    ?error=${row === "error"}
                    data-state=${forced(s)}
                    ?disabled=${s === "Disabled"}
                  ></nsb-checkbox
                ></span>`
              )}`
          )}
          <span class="g-cap g-mono">label</span>
          <span style="grid-column:span 4"><nsb-checkbox checked>Mount the project read-write</nsb-checkbox></span>
        </div>
      </div>
      <div class="g-spec">
        <header><h3>Segmented control</h3><p>2–4 exclusive options; the indicator slides.</p></header>
        <div class="g-body g-stack">
          <div class="g-flex">
            <span class="g-cap g-mono" style="width:60px">live</span>
            <nsb-segmented label="Layout" .options=${LAYOUTS} value="tabs"></nsb-segmented>
            <nsb-segmented label="Project" .options=${[{ value: "last", label: "Last used" }, { value: "ask", label: "Ask" }]} value="last"></nsb-segmented>
          </div>
          <div class="g-flex">
            <span class="g-cap g-mono" style="width:60px">hover</span>
            <nsb-segmented label="Layout hover" .options=${LAYOUTS.map((o) => (o.value === "grid" ? { ...o, state: "hover" as const } : o))} value="tabs"></nsb-segmented>
            <span class="g-cap g-mono" style="margin-left:8px">focus</span>
            <nsb-segmented label="Layout focus" .options=${LAYOUTS.map((o) => (o.value === "grid" ? { ...o, state: "focus" as const } : o))} value="tabs"></nsb-segmented>
          </div>
          <div class="g-flex">
            <span class="g-cap g-mono" style="width:60px">disabled</span>
            <nsb-segmented label="Layout" disabled .options=${LAYOUTS} value="tabs"></nsb-segmented>
            <span class="g-cap g-mono" style="margin-left:8px">icons</span>
            <nsb-segmented
              label="Theme"
              .options=${[
                { value: "dark", label: "Dark", icon: I.moon() },
                { value: "light", label: "Light", icon: I.sun() }
              ]}
              value="dark"
            ></nsb-segmented>
          </div>
          <span class="g-cap">←/→ move and select; only the selected item is in the tab order.</span>
        </div>
      </div>
      <div class="g-spec">
        <header><h3>Slider</h3><p>Always shows its value; snaps to steps.</p></header>
        <div class="g-body g-grid" style="--cols:1">
          <span class="g-cap g-mono">live</span><span><nsb-slider label="Memory" min="1" max="16" value="4" unit=" GB"></nsb-slider></span>
          <span class="g-cap g-mono">hover</span><span><nsb-slider label="vCPUs" min="1" max="8" value="2" unit=" vCPU" data-state="hover"></nsb-slider></span>
          <span class="g-cap g-mono">focus</span><span><nsb-slider label="Share" min="0" max="100" value="70" unit=" %" data-state="focus"></nsb-slider></span>
          <span class="g-cap g-mono">disabled</span><span><nsb-slider label="Share" min="0" max="100" value="30" unit=" %" disabled></nsb-slider></span>
        </div>
      </div>
      <div class="g-spec">
        <header><h3>Shortcut field</h3><p>Click or Enter records the next key combination; Esc cancels, Backspace clears.</p></header>
        <div class="g-body g-grid" style="--cols:1">
          <span class="g-cap g-mono">macOS</span><span><nsb-shortcut-field label="New sandbox" mac value="Meta+KeyN"></nsb-shortcut-field></span>
          <span class="g-cap g-mono">Linux</span><span><nsb-shortcut-field label="Kill" value="Ctrl+Shift+KeyK"></nsb-shortcut-field></span>
          <span class="g-cap g-mono">digits</span><span><nsb-shortcut-field label="Select tab 1–9" mac digits value="Meta+Digit"></nsb-shortcut-field></span>
          <span class="g-cap g-mono">not set</span><span><nsb-shortcut-field label="Open folder" mac></nsb-shortcut-field></span>
          <span class="g-cap g-mono">disabled</span><span><nsb-shortcut-field label="Zoom" mac value="Meta+Enter" disabled></nsb-shortcut-field></span>
        </div>
      </div>
    </div>
  </section>`;
}

/* ---------- 04 · layout ---------- */
function layout(): TemplateResult {
  return html`<section class="g-sec" id="layout">
    ${head("04", "Layout", "How a screen is assembled: section header, cards, rows, dividers.", ["nsb-section", "nsb-disclosure", "nsb-card", "nsb-row", "nsb-divider", "nsb-splitter"])}
    <div class="g-spec">
      <header>
        <h3>The row rule</h3>
        <code>nsb-row</code>
        <p>Label and help on the left, the control at the row's right end. Every form, every Settings section.</p>
      </header>
      <div class="g-body g-stack">
        <div class="g-rule">
          <span class="zone l">label + help · left, grows</span>
          <span class="zone r">control · right end, ≤ 65%</span>
          <nsb-row label="Import from login shell">
            <span slot="help">Runs <code>$SHELL -l</code> once at launch · known key names only</span>
            <nsb-switch checked></nsb-switch>
          </nsb-row>
        </div>
        <div class="g-cols">
          <span class="g-cap">Do: help text sits under the label. Text, number, select, slider and segmented controls are all <code>--nsb-control-width</code> (280 px), so a card's controls share one left edge; below 480 px they go full width under the label. Rows are ≥ 44 px with a hairline between them.</span>
          <span class="g-cap">Don't: no help under the control, no label above a lone field in a form, no centred controls, no full-width selects inside a row.</span>
        </div>
      </div>
    </div>
    <div class="g-cols">
      <nsb-section overline="Settings" heading="Sandboxes" sub="What New sandbox starts with.">
        <nsb-button slot="actions" variant="ghost" size="sm">Reset</nsb-button>
        <nsb-card heading="New sandbox" hint="Pre-filled in the New sandbox sheet.">
          <nsb-row label="Default agent"><nsb-select .options=${AGENTS} value="claude"></nsb-select></nsb-row>
          <nsb-row label="Project" help="Last used, or start with no project.">
            <nsb-segmented .options=${[{ value: "last", label: "Last used" }, { value: "ask", label: "Ask" }]} value="last"></nsb-segmented>
          </nsb-row>
          <nsb-row label="vCPUs"
            ><nsb-text-field type="number" min="1" placeholder="Agent default"><span slot="suffix">vCPU</span></nsb-text-field></nsb-row
          >
          <nsb-row label="Memory" help="Per sandbox. Blank uses the agent's value.">
            <nsb-slider min="1" max="16" value="4" unit=" GB"></nsb-slider>
          </nsb-row>
          <nsb-row label="Auto-start on launch"><nsb-switch></nsb-switch></nsb-row>
          <nsb-row label="Env file" help="Loaded before the app env.">
            <code>~/.config/nanosb/.env</code>
            <nsb-button size="sm">Choose file</nsb-button>
          </nsb-row>
        </nsb-card>
      </nsb-section>
      <div class="g-stack">
        <div class="g-spec">
          <header><h3>Card</h3><p>bg-surface · 1 px border · radius 10 · 14/16 padding</p></header>
          <div class="g-body" style="display:grid;grid-template-columns:1fr 1fr;gap:10px">
            <nsb-card variant="stat" heading="vCPUs"><div style="font:var(--type-title);font-size:17px">2</div></nsb-card>
            <nsb-card variant="stat" heading="Memory"><div style="font:var(--type-title);font-size:17px">4 GB</div></nsb-card>
            <nsb-card variant="empty" style="grid-column:1/-1">${I.folder()}Empty card: dashed border, muted icon and one line.</nsb-card>
            <nsb-card style="grid-column:1/-1"
              ><span slot="heading">Keyboard <mark>short</mark>cuts</span><span slot="hint">Heading and hint slots take markup (a search hit).</span></nsb-card
            >
          </div>
        </div>
        <div class="g-spec">
          <header>
            <h3>Disclosure</h3>
            <code>nsb-disclosure</code>
            <p>A panel section that folds: chevron, cap, count, a dot for changes not applied; its list button stays at the right end.</p>
          </header>
          <div class="g-body g-stack" style="max-width:320px">
            <nsb-disclosure heading="Skills" count="2" dot>
              <nsb-button slot="actions" size="sm" variant="ghost">${I.plus()}Add skills</nsb-button>
              <span class="g-cap">code-review · pdf</span>
            </nsb-disclosure>
            <nsb-disclosure heading="Changed files" count="3" .open=${false}>
              <span class="g-cap">Folded: rows hidden, chevron turned.</span>
            </nsb-disclosure>
          </div>
        </div>
        <div class="g-spec">
          <header><h3>Divider</h3></header>
          <div class="g-body g-stack">
            <div><div class="g-cap g-mono" style="margin-bottom:6px">subtle (default) · between rows</div><nsb-divider></nsb-divider></div>
            <div><div class="g-cap g-mono" style="margin-bottom:6px">strong · around tables, fields</div><nsb-divider strong></nsb-divider></div>
            <div><div class="g-cap g-mono" style="margin-bottom:6px">inset 16 · inside lists</div><nsb-divider inset></nsb-divider></div>
            <div class="g-flex" style="height:22px;flex-wrap:nowrap">
              <span class="g-cap g-mono">vertical</span><nsb-divider vertical></nsb-divider><span class="g-cap">toolbar groups</span
              ><nsb-divider vertical></nsb-divider><span class="g-cap">status bar</span>
            </div>
          </div>
        </div>
      </div>
    </div>
    <div class="g-spec">
      <header>
        <h3>Splitter</h3>
        <code>nsb-splitter · role="separator"</code>
        <p>Resizes the region next to it; the host lays both out. ← → 16 px, Home/End min/max, double-click resets.</p>
      </header>
      <div class="g-body" style="display:grid;grid-template-columns:repeat(4,minmax(0,1fr));gap:16px">
        ${(["rest", "hover", "focus", "live"] as const).map(
          (st) => html`<div>
            <div class="g-cap g-mono" style="margin-bottom:6px">${st}</div>
            <div class="g-split">
              <div class="pane">terminal</div>
              <nsb-splitter
                reverse
                label="Resize the panel"
                min="60"
                max="160"
                .value=${90}
                data-state=${st === "hover" || st === "focus" ? st : nothing}
                @input=${(e: CustomEvent<{ value: number }>) => splitWidth(e)}
                @reset=${(e: Event) => splitWidth(e, 90)}
              ></nsb-splitter>
              <div class="pane side" style="width:90px">panel</div>
            </div>
          </div>`
        )}
      </div>
    </div>
  </section>`;
}

/** The gallery's splitter demo: the host sizes the panel after the line. */
function splitWidth(e: Event, reset?: number): void {
  const sp = e.currentTarget as HTMLElement & { value: number };
  if (reset !== undefined) sp.value = reset;
  const side = sp.nextElementSibling as HTMLElement | null;
  if (side) side.style.width = `${sp.value}px`;
}

/* ---------- 05 · feedback ---------- */
const showSuccess = () => toast({ tone: "success", heading: "Snapshot saved", message: "api-refactor · snap-0412 · 184 MB" });
const showError = () =>
  toast({ tone: "error", heading: "Couldn't start codex", message: "The image pull timed out after 60 s.", actions: [{ label: "Retry" }, { label: "View logs" }] });

const SOCKET_DETAILS = `helper exited with status 1
path must be shorter than SUN_LEN
socket: /Users/me/Library/Application Support/ai.nanosandbox.desktop/very/long/nanosb-home/run/supervisor.sock (188 bytes, limit 104)
Use a shorter NANOSB_HOME.`;

let progress = 62;
function tickProgress(): void {
  progress = progress >= 100 ? 8 : progress + 6;
  document.querySelectorAll<NsbProgress>("nsb-progress[data-live]").forEach((p) => (p.value = progress));
  const out = document.getElementById("prog-val");
  if (out) out.textContent = `${progress}%`;
}

function feedback(): TemplateResult {
  const row = (cap: string, body: TemplateResult) => html`<div class="g-flex"><span class="g-cap g-mono" style="width:64px">${cap}</span>${body}</div>`;
  return html`<section class="g-sec" id="feedback">
    ${head("05", "Feedback", "Telling you what happened, what is happening, and what is wrong.", [
      "nsb-chip",
      "nsb-badge",
      "nsb-status-dot",
      "nsb-tooltip",
      "nsb-toast",
      "nsb-banner",
      "nsb-progress",
      "nsb-step",
      "nsb-skeleton",
      "nsb-sparkline"
    ])}
    <div class="g-cols">
      <div class="g-spec">
        <header><h3>Chip, badge, status</h3><p>Mono 10.5 px chips; colour carries meaning, never alone.</p></header>
        <div class="g-body g-stack" style="gap:14px">
          ${row("outline", html`<nsb-chip tone="ok">ok</nsb-chip><nsb-chip tone="warn">warn</nsb-chip><nsb-chip tone="error">error</nsb-chip><nsb-chip tone="info">info</nsb-chip><nsb-chip>neutral</nsb-chip>`)}
          ${row(
            "soft",
            html`<nsb-chip variant="soft" tone="ok">running</nsb-chip><nsb-chip variant="soft" tone="warn">starting</nsb-chip><nsb-chip variant="soft" tone="error">failed</nsb-chip><nsb-chip variant="soft" tone="info">nanosb/a3f9c1</nsb-chip><nsb-chip variant="soft">opus-4</nsb-chip>`
          )}
          ${row("interactive", html`<nsb-chip interactive haspopup="dialog">Env 3</nsb-chip><nsb-chip interactive haspopup="dialog">MCP 2</nsb-chip><nsb-chip interactive haspopup="dialog">Snapshots 1</nsb-chip>`)}
          ${row("source", html`<nsb-chip source="stored"></nsb-chip><nsb-chip source="environment"></nsb-chip><nsb-chip source="login-shell"></nsb-chip><nsb-chip source="missing"></nsb-chip>`)}
          ${row(
            "status",
            html`<nsb-status-dot>running</nsb-status-dot><nsb-status-dot tone="warn" pulse>starting</nsb-status-dot><nsb-status-dot tone="error">error</nsb-status-dot><nsb-status-dot tone="idle">stopped</nsb-status-dot>`
          )}
          ${row("badge", html`<nsb-badge count="5"></nsb-badge><nsb-badge count="12"></nsb-badge><nsb-badge></nsb-badge><span class="g-cap">count on rail items, dot for “new”.</span>`)}
        </div>
      </div>
      <div class="g-spec">
        <header><h3>Tooltip</h3><p>400 ms delay, fades in 200 ms. Label + shortcut.</p></header>
        <div class="g-body g-stack" style="gap:22px">
          <div class="g-flex" style="padding:34px 0 0 44px;gap:80px;flex-wrap:nowrap">
            <nsb-tooltip text="New sandbox" kbd="⌘N" data-state="open"><nsb-icon-button variant="outline" label="New sandbox">${I.plus()}</nsb-icon-button></nsb-tooltip>
            <nsb-tooltip text="Logs" data-state="open"><nsb-icon-button label="Logs">${I.log()}</nsb-icon-button></nsb-tooltip>
            <nsb-tooltip text="Snapshot" kbd="⌘⇧S"><nsb-icon-button variant="outline" label="Snapshot">${I.camera()}</nsb-icon-button></nsb-tooltip>
          </div>
          <span class="g-cap"
            >The first two are pinned open; hover or focus the camera. Shown on hover and keyboard focus; hidden on Esc, scroll and press. Never holds
            interactive content — use a menu for that.</span
          >
        </div>
      </div>
    </div>
    <div class="g-spec">
      <header>
        <h3>Toast</h3>
        <p>Bottom-right, stacks up, 5 s unless it has an action.</p>
        <div class="end">
          <nsb-button size="sm" @click=${showSuccess}>Show success</nsb-button>
          <nsb-button size="sm" @click=${showError}>Show error</nsb-button>
        </div>
      </header>
      <div class="g-body g-flex" style="gap:14px;align-items:flex-start;flex-wrap:nowrap">
        <nsb-toast style="flex:1 1 0;min-width:0" duration="0" tone="success" heading="Snapshot saved" message="api-refactor · snap-0412 · 184 MB"></nsb-toast>
        <nsb-toast style="flex:1 1 0;min-width:0" duration="0" tone="error" heading="Couldn't start codex" message="The image pull timed out after 60 s."
          ><nsb-button slot="action" size="sm">Retry</nsb-button><nsb-button slot="action" size="sm" variant="ghost">View logs</nsb-button></nsb-toast
        >
        <nsb-toast style="flex:1 1 0;min-width:0" duration="0" tone="warning" heading="Drag-and-drop unavailable" message="Use Open folder instead."></nsb-toast>
        <nsb-toast style="flex:1 1 0;min-width:0" duration="0" heading="Update available" message="Runtime 0.4.0 is ready to install."></nsb-toast>
      </div>
    </div>
    <div class="g-spec">
      <header><h3>Banner</h3><p>Full-width, under the title bar. Short summary; the full text behind Details.</p></header>
      <div class="g-body">
        <div class="g-win">
          <div class="tb"><i></i><i></i><i></i></div>
          <nsb-banner tone="error" expanded details=${SOCKET_DETAILS}
            ><b>Runtime didn't start:</b> NANOSB_HOME path is too long for a socket (188 &gt; 104).<nsb-button slot="actions" size="sm" variant="ghost"
              >${I.refresh("icon")}Retry</nsb-button
            ></nsb-banner
          >
          <nsb-banner tone="warning" details="missing capabilities: images, snapshots"
            >Runtime 0.2.1 is older than this app expects (0.3.0). Some features are off.<nsb-button slot="actions" size="sm" variant="ghost"
              >Dismiss</nsb-button
            ></nsb-banner
          >
          <div class="fill"><nsb-skeleton style="width:40%"></nsb-skeleton><nsb-skeleton style="width:70%"></nsb-skeleton></div>
        </div>
      </div>
    </div>
    <div class="g-cols">
      <div class="g-spec">
        <header><h3>Progress</h3><p>Determinate when we know, indeterminate when we don't.</p></header>
        <div class="g-body g-stack" style="gap:16px">
          <div>
            <div class="g-flex" style="justify-content:space-between;margin-bottom:6px">
              <span class="g-cap">Pulling ghcr.io/nanosandbox/claude:0.3</span><span class="g-mono" id="prog-val">62%</span>
            </div>
            <nsb-progress data-live value="62" label="Pulling image"></nsb-progress>
          </div>
          <div><div class="g-cap" style="margin-bottom:6px">Waiting for the runtime…</div><nsb-progress label="Waiting for the runtime"></nsb-progress></div>
          <div class="g-flex" style="gap:20px">
            <nsb-progress circular data-live value="62" label="Pulling image"></nsb-progress>
            <nsb-progress circular label="Loading"></nsb-progress>
            <nsb-progress circular size="18" label="Loading" style="color:var(--text-muted)"></nsb-progress>
            <nsb-progress circular size="14" plain label="Loading" style="color:var(--text-muted)"></nsb-progress>
            <span class="g-cap">ring 28 · spinner 28 / 18 / 14</span>
          </div>
        </div>
      </div>
      <div class="g-spec">
        <header><h3>Step list</h3><p>Work in steps: one row each, the running one with its detail and bar; a failed one says why, the later ones wait.</p></header>
        <div class="g-body g-stack" role="list" style="gap:12px">
          <nsb-step status="done" label="Check this computer" detail="macOS 15.2 · arm64 · Hypervisor.framework available"></nsb-step>
          <nsb-step status="running" label="Install the runtime" detail="Copying files · 40 MB of 92 MB" value="40" max="92"></nsb-step>
          <nsb-step status="warning" label="Check runtime files" detail="gvproxy is missing: sandboxes use simpler networking."></nsb-step>
          <nsb-step status="failed" label="Start the runtime" detail="You cannot read and write /dev/kvm, so sandboxes cannot start."></nsb-step>
          <nsb-step status="skipped" label="Check your data" detail="Waiting for the step above"></nsb-step>
          <nsb-step label="Pending step"></nsb-step>
        </div>
      </div>
      <div class="g-spec">
        <header><h3>Skeleton</h3><p>Only for first loads over 300 ms; shapes match the content.</p></header>
        <div class="g-body g-stack" style="gap:12px">
          <div style="display:grid;grid-template-columns:repeat(3,1fr);gap:8px">
            ${[
              [50, 70],
              [40, 55],
              [60, 45]
            ].map(
              ([a, b]) =>
                html`<nsb-card variant="stat"
                  ><div class="g-stack" style="gap:8px"><nsb-skeleton style="width:${a}%;height:8px"></nsb-skeleton><nsb-skeleton style="width:${b}%;height:14px"></nsb-skeleton></div
                ></nsb-card>`
            )}
          </div>
          <div class="g-stack" style="gap:12px;padding:4px 2px" aria-busy="true">
            ${[120, 90, 140].map(
              (w) =>
                html`<div class="g-flex" style="gap:10px;flex-wrap:nowrap">
                  <nsb-skeleton circle style="width:8px;height:8px"></nsb-skeleton><nsb-skeleton style="width:${w}px"></nsb-skeleton
                  ><nsb-skeleton style="width:60px;margin-left:auto"></nsb-skeleton>
                </div>`
            )}
          </div>
        </div>
      </div>
    </div>
    <div class="g-spec">
      <header><h3>Sparkline</h3><p>The last two minutes of a metric inside a stat cell; the number stays as text.</p></header>
      <div class="g-body" style="display:grid;grid-template-columns:repeat(3,1fr);gap:8px">
        ${(
          [
            ["CPU", "12%", [4, 9, 6, 12, 7, 10, 8, 14, 9, 12], 100],
            ["Memory", "812 MB", [30, 32, 33, 40, 41, 41, 42, 42, 43, 44], 100],
            ["Disk", "no samples", [], 100]
          ] as const
        ).map(
          ([cap, val, data, max]) =>
            html`<nsb-card variant="stat"
              ><div class="g-stack" style="gap:6px"><span class="g-cap">${cap}</span><span class="g-mono">${val}</span
              ><nsb-sparkline .values=${[...data]} max=${max} label="${cap}, last 2 minutes"></nsb-sparkline></div
            ></nsb-card>`
        )}
      </div>
    </div>
  </section>`;
}

/* ---------- 06 · overlays ---------- */
const MENU: MenuEntry[] = [
  { value: "terminal", label: "Open terminal", icon: I.terminal(), shortcut: "↵" },
  { value: "logs", label: "View logs", icon: I.log(), shortcut: "⌘L" },
  { value: "snapshot", label: "Take snapshot", icon: I.camera(), shortcut: "⌘⇧S" },
  { value: "rename", label: "Rename", icon: I.edit() },
  { separator: true },
  { value: "stop", label: "Stop", icon: I.stop(), shortcut: "⌘." },
  { value: "remove", label: "Remove", icon: I.trash(), danger: true, shortcut: "⌘⌫" }
];

const live = (id: string) => () => document.querySelector<NsbDialog | NsbSheet>(`#${id}`)?.show();
function onMenu(e: CustomEvent<{ value: string }>): void {
  if (e.detail.value === "remove") return live("live-dialog")();
  const item = MENU.find((m) => "value" in m && m.value === e.detail.value);
  toast({ tone: "success", heading: item && "label" in item ? item.label : e.detail.value, message: "api-refactor" });
}

const ghost = (widths: number[]) => html`<div class="ghost-ui">${widths.map((w) => html`<nsb-skeleton style="width:${w}%;animation:none"></nsb-skeleton>`)}</div>`;

function dialogContent(): TemplateResult {
  return html`${I.trash("icon")}<span class="g-mono">api-refactor</span> stops and its clone is deleted. Commits already fetched to
    <span class="g-mono">nanosb/a3f9c1</span> stay in your repo.
    <nsb-checkbox slot="body">Also delete the branch</nsb-checkbox>
    <nsb-button slot="actions" data-close="cancel">Cancel</nsb-button>
    <nsb-button slot="actions" variant="danger" solid data-close="remove">${I.trash("icon")}Remove sandbox</nsb-button>`;
}

function sheetContent(): TemplateResult {
  return html`<nsb-chip slot="meta" variant="soft">api-refactor</nsb-chip>
    <nsb-button slot="actions" size="sm">Add variable</nsb-button>
    <nsb-row label="Env file" help="Loaded first."><nsb-button size="sm">Choose file</nsb-button></nsb-row>
    <nsb-row label="Login shell" help="Import known keys."><nsb-switch checked></nsb-switch></nsb-row>
    <nsb-row label="Permissions"
      ><nsb-select size="sm" .options=${[{ value: "default", label: "default" }, { value: "strict", label: "strict" }]} value="default"></nsb-select
    ></nsb-row>
    <nsb-row label="ANTHROPIC_API_KEY"><nsb-chip source="stored"></nsb-chip></nsb-row>
    <nsb-button slot="footer" variant="ghost" data-close="cancel">Cancel</nsb-button>
    <nsb-button slot="footer" variant="filled" data-close="save">Save</nsb-button>`;
}

function overlays(): TemplateResult {
  return html`<section class="g-sec" id="overlays">
    ${head("06", "Overlays", "Surfaces above the page. Esc closes, focus is trapped and returned.", ["nsb-dialog", "nsb-menu", "nsb-sheet"])}
    <div class="g-cols">
      <div class="g-spec">
        <header>
          <h3>Dialog · confirm destructive</h3>
          <div class="end"><nsb-button size="sm" @click=${live("live-dialog")}>${I.play("icon")}Animate</nsb-button></div>
        </header>
        <div class="g-body flush">
          <div class="g-stage">
            ${ghost([30, 80, 65, 72])}
            <nsb-dialog data-state="open" tone="danger" heading="Remove sandbox?">${dialogContent()}</nsb-dialog>
          </div>
        </div>
      </div>
      <div class="g-spec">
        <header>
          <h3>Menu · popover</h3>
          <p>Row actions and overflow.</p>
          <div class="end">
            <nsb-menu align="end" label="Sandbox actions" .items=${MENU} @select=${onMenu} style="--menu-width:230px"
              ><nsb-button slot="trigger" size="sm">${I.more("icon")}Open live</nsb-button></nsb-menu
            >
          </div>
        </header>
        <div class="g-body flush">
          <div class="g-stage">
            <div class="ghost-ui">
              <div class="g-flex" style="justify-content:space-between">
                <nsb-status-dot><span class="g-mono">api-refactor</span></nsb-status-dot>
                <span class="g-flex" style="gap:4px">
                  <nsb-icon-button size="sm" label="Logs">${I.log()}</nsb-icon-button>
                  <nsb-menu data-state="open" align="end" label="Sandbox actions" .items=${MENU} .active=${2} style="--menu-width:230px"
                    ><nsb-icon-button slot="trigger" size="sm" selected label="More">${I.more()}</nsb-icon-button></nsb-menu
                  >
                </span>
              </div>
            </div>
          </div>
        </div>
      </div>
    </div>
    <div class="g-spec">
      <header>
        <h3>Sheet · side</h3>
        <p>Forms and detail that need more room than a dialog; the page stays visible.</p>
        <div class="end"><nsb-button size="sm" @click=${live("live-sheet")}>${I.play("icon")}Animate</nsb-button></div>
      </header>
      <div class="g-body flush">
        <div class="g-stage" style="height:340px">
          ${ghost([30, 85, 70, 78, 62])}
          <nsb-sheet data-state="open" heading="Environment" sub="Variables for this sandbox. Secrets are stored encrypted by Nanosandbox.">${sheetContent()}</nsb-sheet>
        </div>
      </div>
    </div>
  </section>`;
}

/* ---------- 07 · navigation ---------- */
const TABS: TabItem[] = [
  { value: "overview", label: "Overview" },
  { value: "logs", label: "Logs", count: 128 },
  { value: "files", label: "Files", count: 3 },
  { value: "env", label: "Env" },
  { value: "snapshots", label: "Snapshots" }
];
const TAB_STATES: TabItem[] = [
  { value: "overview", label: "Overview" },
  { value: "logs", label: "Logs", count: 128, state: "hover" },
  { value: "files", label: "Files", count: 3, state: "focus" },
  { value: "mcp", label: "MCP", count: 2, dot: true, dotLabel: "1 server needs Connect" },
  { value: "snapshots", label: "Snapshots", disabled: true }
];

function navigation(): TemplateResult {
  const state = (cap: string, el: TemplateResult) => html`<div><div class="g-cap g-mono">${cap}</div>${el}</div>`;
  const railState = (cap: string, el: TemplateResult) => html`<div class="g-stack" style="gap:6px;align-items:center">${el}<span class="g-cap g-mono">${cap}</span></div>`;
  return html`<section class="g-sec" id="navigation">
    ${head("07", "Navigation", "Where you are and where you can go. Accent marks the current place, nothing else.", ["nsb-tabs", "nsb-nav-list", "nsb-nav-item"])}
    <div class="g-spec">
      <header><h3>Tabs · underline</h3><p>← → move, Home/End; the underline slides.</p></header>
      <div class="g-body g-stack" style="gap:18px">
        <div><p class="g-ch" style="margin:0 0 10px">Live</p><nsb-tabs label="Sandbox" .tabs=${TABS} value="overview"></nsb-tabs></div>
        <div>
          <p class="g-ch" style="margin:0 0 10px">States · selected, hover, focus, dot, disabled</p>
          <nsb-tabs label="Sandbox states" .tabs=${TAB_STATES} value="overview"></nsb-tabs>
        </div>
        <div><p class="g-ch" style="margin:0 0 10px">Compact · a 420 px drawer</p><nsb-tabs compact label="Sandbox compact" style="width:400px" .tabs=${TAB_STATES.map((t) => ({ ...t, state: undefined, disabled: false }))} value="overview"></nsb-tabs></div>
      </div>
    </div>
    <div class="g-spec">
      <header><h3>Nav list &amp; rail</h3><p>The Settings sidebar and the main rail share one item model: 18 px monochrome icon, accent tint + bar when current.</p></header>
      <div class="g-body flush" style="display:grid;grid-template-columns:52px 220px minmax(0,1fr)">
        <nsb-nav-list variant="rail" label="Main" value="settings">
          <nsb-nav-item value="workspace" label="Workspace">${I.grid("icon")}</nsb-nav-item>
          <nsb-nav-item value="sandboxes" label="Sandboxes" count="5">${I.box("icon")}</nsb-nav-item>
          <nsb-nav-item value="images" label="Images">${I.layers("icon")}</nsb-nav-item>
          <nsb-nav-item value="volumes" label="Volumes">${I.disk("icon")}</nsb-nav-item>
          <nsb-nav-item value="secrets" label="Secrets">${I.key("icon")}</nsb-nav-item>
          <span style="flex:1;min-height:24px"></span>
          <nsb-nav-item value="settings" label="Settings">${I.gear("icon")}</nsb-nav-item>
        </nsb-nav-list>
        <nsb-nav-list label="Settings" value="keys" style="border-right:1px solid var(--border-subtle)">
          <nsb-text-field type="search" label="Find a setting" placeholder="Find a setting" style="width:auto;margin:0 4px 10px"></nsb-text-field>
          <div data-group>Sandboxes</div>
          <nsb-nav-item value="sandboxes">${I.box("icon")}Sandboxes</nsb-nav-item>
          <nsb-nav-item value="keys" count="4">${I.key("icon")}Provider keys</nsb-nav-item>
          <div data-group>System</div>
          <nsb-nav-item value="runtime">${I.disk("icon")}Runtime &amp; storage</nsb-nav-item>
          <nsb-nav-item value="terminal">${I.terminal("icon")}Terminal &amp; appearance</nsb-nav-item>
          <div data-group>App</div>
          <nsb-nav-item value="about">${I.info("icon")}About</nsb-nav-item>
        </nsb-nav-list>
        <div class="g-stack" style="padding:16px 20px;gap:18px">
          <div>
            <p class="g-ch" style="margin:0 0 10px">Nav item states</p>
            <div style="display:grid;grid-template-columns:repeat(2,minmax(0,1fr));gap:8px 16px;max-width:460px">
              ${state("default", html`<nsb-nav-item>${I.disk("icon")}Runtime &amp; storage</nsb-nav-item>`)}
              ${state("hover", html`<nsb-nav-item data-state="hover">${I.disk("icon")}Runtime &amp; storage</nsb-nav-item>`)}
              ${state("focus-visible", html`<nsb-nav-item data-state="focus">${I.disk("icon")}Runtime &amp; storage</nsb-nav-item>`)}
              ${state("current", html`<nsb-nav-item current style="margin-left:8px">${I.disk("icon")}Runtime &amp; storage</nsb-nav-item>`)}
            </div>
          </div>
          <div>
            <p class="g-ch" style="margin:0 0 10px">Rail item states</p>
            <div class="g-flex" style="gap:22px;padding-left:10px">
              ${railState("default", html`<nsb-nav-item variant="rail" label="Images">${I.layers("icon")}</nsb-nav-item>`)}
              ${railState("hover", html`<nsb-nav-item variant="rail" label="Images" data-state="hover">${I.layers("icon")}</nsb-nav-item>`)}
              ${railState("focus", html`<nsb-nav-item variant="rail" label="Images" data-state="focus">${I.layers("icon")}</nsb-nav-item>`)}
              ${railState("current", html`<nsb-nav-item variant="rail" label="Images" current>${I.layers("icon")}</nsb-nav-item>`)}
              ${railState("badge", html`<nsb-nav-item variant="rail" label="Sandboxes" count="5">${I.box("icon")}</nsb-nav-item>`)}
            </div>
          </div>
          <span class="g-cap">Icons stay monochrome (<span class="g-mono">--text-muted</span>); only the current item's icon takes <span class="g-mono">--accent</span>. No coloured tiles.</span>
        </div>
      </div>
    </div>
  </section>`;
}

/* ---------- 08 · data ---------- */
const TABLE_COLUMNS: TableColumn[] = [
  { key: "name", label: "Name", sortable: true },
  { key: "agent", label: "Agent" },
  { key: "status", label: "Status" },
  { key: "branch", label: "Branch" },
  { key: "cpu", label: "CPU", align: "end" },
  { key: "mem", label: "Memory", align: "end" },
  { key: "up", label: "Uptime", align: "end" }
];
const SANDBOXES: [string, string, StatusTone, string, string, string, string, string][] = [
  ["api-refactor", "claude", "ok", "running", "nanosb/a3f9c1", "38%", "1.8 GB", "14m"],
  ["docs-sweep", "codex", "ok", "running", "nanosb/7be210", "12%", "1.1 GB", "52m"],
  ["flaky-tests", "goose", "warn", "starting", "nanosb/c41d08", "—", "—", "8s"],
  ["ui-kit", "opencode", "idle", "stopped", "nanosb/91aa4e", "—", "—", "—"],
  ["perf-probe", "aider", "error", "error", "nanosb/5d02f7", "—", "—", "—"],
  ["shim-spec", "claude", "ok", "running", "nanosb/e8811c", "21%", "2.0 GB", "3h"],
  ["sdk-go", "codex", "ok", "running", "nanosb/40ab9d", "7%", "0.9 GB", "2h"],
  ["migrations", "claude", "idle", "stopped", "nanosb/13ce70", "—", "—", "—"],
  ["release-notes", "goose", "ok", "running", "nanosb/b7f3a2", "4%", "0.7 GB", "26m"]
];
const TABLE_ROWS: TableRow[] = SANDBOXES.map(([name, agent, tone, status, branch, cpu, mem, up], i) => ({
  id: name,
  label: name,
  state: i === 1 ? "hover" : undefined,
  cells: {
    name: html`<span class="g-mono" style="color:var(--text)">${name}</span>`,
    agent,
    status: html`<nsb-status-dot tone=${tone} ?pulse=${tone === "warn"}>${status}</nsb-status-dot>`,
    branch: html`<nsb-chip tone="info">${branch}</nsb-chip>`,
    cpu,
    mem,
    up
  }
}));
const rowActions = (r: TableRow) =>
  html`<nsb-icon-button size="sm" label="Open terminal for ${r.id}" tabindex="-1">${I.terminal()}</nsb-icon-button
    ><nsb-icon-button size="sm" label="More for ${r.id}" tabindex="-1">${I.more()}</nsb-icon-button>`;

function data(): TemplateResult {
  return html`<section class="g-sec" id="data">
    ${head("08", "Data", "Light tables: sticky header, hover, selection, row actions on hover.", ["nsb-table"])}
    <div class="g-spec">
      <header><h3>Table</h3><p>Scroll it: the header sticks and gains a shadow. Click a row to select; ↑ ↓ move, Space toggles.</p></header>
      <div class="g-body">
        <nsb-table
          label="Sandboxes"
          selectable
          style="--table-max-height:236px"
          .columns=${TABLE_COLUMNS}
          .rows=${TABLE_ROWS}
          .selected=${["flaky-tests"]}
          .rowActions=${rowActions}
        ></nsb-table>
        <div class="g-flex" style="margin-top:10px;gap:18px">
          <span class="g-cap g-mono">row 2: hover</span><span class="g-cap g-mono">row 3: selected (accent tint + 2 px bar)</span
          ><span class="g-cap g-mono">header: sticky</span>
        </div>
      </div>
    </div>
  </section>`;
}

/* ---------- 09 · motion ---------- */
const MOTION: [string, string, string, string][] = [
  ["State layer, switch, checkbox", "opacity/transform · fast · standard", "same", "instant thumb; layer fades"],
  ["Tooltip", "fade + 2 px · base · decelerate · 400 ms delay", "fade · fast · accelerate", "fade only"],
  ["Menu, select list, popover", "fade + scale .96 + 4 px · base · decelerate", "fade + scale · fast · accelerate", "fade only, fast"],
  ["Toast", "fade + 8 px up · base · decelerate", "fade · fast · accelerate", "fade only, fast"],
  ["Dialog + scrim", "fade + scale .96 · base · emphasized", "fade · fast · accelerate", "fade only, fast"],
  ["Sheet (side, bottom)", "fade + 24 px slide · slow · emphasized", "fade + slide · base · accelerate", "fade only, fast"],
  ["Tab / segmented indicator", "transform + width · base · standard", "", "jumps"],
  ["Spinner, indeterminate bar, skeleton", "continuous loops", "", "spinner slows, bar pulses, skeleton static"]
];
const motionNote = () => (reduce ? "Reduced motion: opacity only, 120 ms" : "Full motion");

function motion(): TemplateResult {
  return html`<section class="g-sec" id="motion">
    ${head("09", "Motion", "Enter decelerates, leave accelerates and is quicker. Toggle “Reduce motion” at the top to compare.", ["ui/src/internal/motion.ts"])}
    <div class="g-spec">
      <header><h3>Playground</h3><p>Each trigger runs the real enter, then Esc / click-away / timer runs the leave.</p></header>
      <div class="g-body g-stack" style="gap:16px">
        <div class="g-flex">
          <nsb-button variant="filled" @click=${showSuccess}>${I.bell("icon")}Toast</nsb-button>
          <nsb-menu label="Sandbox actions" .items=${MENU} @select=${onMenu} style="--menu-width:230px"
            ><nsb-button slot="trigger">${I.more("icon")}Menu</nsb-button></nsb-menu
          >
          <nsb-button @click=${live("live-dialog")}>${I.stack("icon")}Dialog</nsb-button>
          <nsb-button @click=${live("live-sheet")}>${I.layout("icon")}Sheet</nsb-button>
          <span class="g-cap" id="motion-note" style="margin-left:6px">${motionNote()}</span>
        </div>
        <table class="g-motion-table">
          <thead>
            <tr><th>Element</th><th>Enter</th><th>Leave</th><th>Reduced motion</th></tr>
          </thead>
          <tbody>
            ${MOTION.map(
              ([el, enter, leave, reduced]) =>
                html`<tr>
                  <td>${el}</td>
                  ${leave ? html`<td><code>${enter}</code></td><td><code>${leave}</code></td>` : html`<td colspan="2"><code>${enter}</code></td>`}
                  <td>${reduced}</td>
                </tr>`
            )}
          </tbody>
        </table>
      </div>
    </div>
  </section>`;
}

/* ---------- page ---------- */
function head(num: string, title: string, sub: string, tags: string[]): TemplateResult {
  return html`<header class="g-sec-head">
    <div><span class="num">${num}</span><h2>${title}</h2><p>${sub}</p></div>
    <div class="g-tags">${tags.map((t) => html`<code>${t}</code>`)}</div>
  </header>`;
}

function page(): TemplateResult {
  return html`<div class="g-top">
      <h1>@nanosandbox/ui</h1>
      <span class="g-cap">Kit gallery · reference only, no app data</span>
      <div class="end">
        <nsb-segmented
          label="Theme"
          .options=${[
            { value: "dark", label: "Dark", icon: I.moon() },
            { value: "light", label: "Light", icon: I.sun() },
            { value: "system", label: "System" }
          ]}
          .value=${theme}
          @change=${(e: CustomEvent<{ value: string }>) => {
            theme = e.detail.value as Theme;
            store.set("nsb-ui-theme", theme);
            applyPrefs();
          }}
        ></nsb-segmented>
        <span class="g-cap">Reduce motion</span>
        <nsb-switch
          label="Reduce motion"
          ?checked=${reduce}
          @change=${(e: CustomEvent<{ checked: boolean }>) => {
            reduce = e.detail.checked;
            store.set("nsb-ui-motion", reduce ? "reduce" : "full");
            applyPrefs();
          }}
        ></nsb-switch>
      </div>
    </div>
    <main>${foundations()} ${actions()} ${inputs()} ${layout()} ${feedback()} ${overlays()} ${navigation()} ${data()} ${motion()}</main>
    <nsb-dialog id="live-dialog" tone="danger" heading="Remove sandbox?">${dialogContent()}</nsb-dialog>
    <nsb-sheet id="live-sheet" heading="Environment" sub="Variables for this sandbox. Secrets are stored encrypted by Nanosandbox.">${sheetContent()}</nsb-sheet>
    <nsb-toaster></nsb-toaster>`;
}

applyPrefs();
const mountPoint = document.getElementById("app") ?? document.body.appendChild(document.createElement("div"));
render(page(), mountPoint);
setInterval(tickProgress, 1400);
