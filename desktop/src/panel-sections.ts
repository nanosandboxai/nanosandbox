// The sections of a sandbox's panel: their names, icons, order and what an
// empty one says. Every panel is drawn from this one list, whoever runs the
// sandbox, so a section is added, renamed or moved here and nowhere else.
import list from "./panel-sections.json" with { type: "json" };
import type { BarIconName } from "./components/icons";

export type SectionKey = keyof typeof list;

export interface PanelSection {
  name: string;
  icon: BarIconName;
  empty: string;
}

export const PANEL_SECTIONS = list as Record<SectionKey, PanelSection>;

/** The sections from top to bottom. */
export const SECTION_ORDER = Object.keys(list) as SectionKey[];

/** Every section in its place. A panel that forgets one does not compile; `nothing` is for what a sandbox can't have. */
export const inOrder = (parts: Record<SectionKey, () => unknown>): unknown[] => SECTION_ORDER.map((key) => parts[key]());
