import { LitElement, css, html } from "lit";

/** What a robot's face does; "" looks straight ahead. */
type Face = "" | "think" | "work" | "done";

/**
 * The agents that have a robot of their own, with its face. Its colour is
 * the token `--agent-<id>`: our own robot, never the maker's logo. A sandbox
 * without an agent, or with another one, gets the robot in the accent.
 */
export const AGENT_FACES: Readonly<Record<string, Face>> = {
  claude: "think",
  goose: "work",
  codex: "think",
  cursor: "",
  opencode: "work",
  aider: "done",
  gemini: "",
  crush: "done",
  "oh-my-openagent": "think",
  "oh-my-codex": "work",
  "oh-my-claude": "done"
};

/** Eye rotation (left, right) and offset of each face. */
const EYES: Record<Face, [left: number, right: number, dy: number]> = {
  "": [0, 0, 0],
  think: [-90, -90, -8],
  work: [90, 90, 8],
  done: [0, 180, 0]
};

const STAR = "0l6 14 14 6-14 6-6 14-6-14-14-6 14-6z";

/**
 * `<nsb-agent-icon agent="claude">`: the agent's robot, 26 px (set
 * `--agent-icon` for another size). It stands still: on the desktop nothing
 * moves for as long as the window is open. Decoration only (the agent's name
 * is always beside it), so it is hidden from screen readers.
 */
export class NsbAgentIcon extends LitElement {
  static properties = { agent: {}, glow: { type: Boolean, reflect: true } };

  /** The agent's id, or null: the accent's robot. */
  agent: string | null = null;
  /** The Nanosandbox logo of a page or a window: the accent's robot in a soft light. */
  glow = false;

  static styles = css`
    :host {
      display: inline-grid;
      flex: none;
      width: var(--agent-icon, 26px);
      height: var(--agent-icon, 26px);
    }
    :host([hidden]) {
      display: none;
    }
    svg {
      display: block;
      width: 100%;
      height: 100%;
      overflow: visible;
      transform: scale(1.2);
      fill: none;
      stroke-linecap: round;
      stroke-linejoin: round;
    }
    .hd {
      fill: var(--bot-face);
    }
    :host([glow]) .hd {
      filter: drop-shadow(0 0 9px color-mix(in srgb, currentColor 75%, transparent));
    }
    .hd,
    .m {
      stroke: currentColor;
    }
    .e {
      stroke: var(--bot-eyes);
    }
    .sp {
      fill: currentColor;
    }
  `;

  connectedCallback(): void {
    super.connectedCallback();
    this.setAttribute("aria-hidden", "true");
  }

  render() {
    const face = (this.agent !== null && AGENT_FACES[this.agent]) || "";
    const colour = this.agent !== null && this.agent in AGENT_FACES ? `var(--agent-${this.agent})` : "var(--accent)";
    const [left, right, dy] = EYES[face];
    const eye = (x: number, turn: number) => `translate(${x} ${262 + dy}) rotate(${turn})`;
    return html`<svg viewBox="96 96 320 320" aria-hidden="true" style="color: ${colour}">
        <rect class="hd" x="116" y="140" width="280" height="232" rx="64" stroke-width="14" />
        <g class="sp" transform="translate(166 164)">
          <path d=${`M0 ${STAR}`} /><path d=${`M42 ${STAR}`} /><path d=${`M84 ${STAR}`} />
        </g>
        <path class="e" stroke-width="18" transform=${eye(206, left)} d="M-16 -28l32 28-32 28" />
        <path class="e" stroke-width="18" transform=${eye(306, right)} d="M-16 -28l32 28-32 28" />
        <path class="m" stroke-width="16" d=${face === "done" ? "M216 326q40 26 80 0" : "M226 332h60"} />
      </svg>`;
  }
}

customElements.define("nsb-agent-icon", NsbAgentIcon);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-agent-icon": NsbAgentIcon;
  }
}
