/**
 * @nanosandbox/ui — every kit component. Importing this module registers all
 * `nsb-*` tags; an app that already defines one of these names imports the
 * per-component entries (`@nanosandbox/ui/button`, …) instead.
 */
export { NsbButton, type ButtonVariant, type ControlSize } from "./button";
export { NsbIconButton } from "./icon-button";
export { NsbTextField, type TextFieldType, type ValueDetail } from "./text-field";
export { NsbSelect, type SelectOption } from "./select";
export { NsbSwitch, type CheckedDetail } from "./switch";
export { NsbCheckbox } from "./checkbox";
export { NsbSegmented, type SegmentedOption } from "./segmented";
export { NsbSlider, type NumberDetail } from "./slider";
export { NsbCard, type CardVariant } from "./card";
export { NsbSection } from "./section";
export { NsbDivider } from "./divider";
export { NsbRow } from "./row";

/** Every tag this kit defines (kept in sync by tests/gallery.test.ts). */
export const KIT_TAGS: readonly string[] = [
  "nsb-button",
  "nsb-icon-button",
  "nsb-text-field",
  "nsb-select",
  "nsb-switch",
  "nsb-checkbox",
  "nsb-segmented",
  "nsb-slider",
  "nsb-card",
  "nsb-section",
  "nsb-divider",
  "nsb-row"
];
