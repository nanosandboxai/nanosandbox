/**
 * @nanosandbox/ui — every kit component. Importing this module registers all
 * `nsb-*` tags; an app that already defines one of these names imports the
 * per-component entries (`@nanosandbox/ui/button`, …) instead.
 */
export { NsbButton, type ButtonVariant, type ControlSize } from "./button";
export { NsbIconButton } from "./icon-button";
export { NsbTextField, type TextFieldType, type ValueDetail } from "./text-field";
export { NsbSelect, type SelectOption } from "./select";
export { NsbCombobox, substring, type ComboboxOption, type ComboboxFilter } from "./combobox";
export { NsbSwitch, type CheckedDetail } from "./switch";
export { NsbCheckbox } from "./checkbox";
export { NsbSegmented, type SegmentedOption } from "./segmented";
export { NsbSlider, type NumberDetail } from "./slider";
export { NsbShortcutField, shortcutParts, shortcutText } from "./shortcut-field";
export { NsbCard, type CardVariant } from "./card";
export { NsbSection } from "./section";
export { NsbDisclosure, DISCLOSURE_STORAGE_PREFIX } from "./disclosure";
export { NsbDivider } from "./divider";
export { NsbSplitter } from "./splitter";
export { NsbRow } from "./row";
export { NsbChip, type ChipTone, type ChipSource } from "./chip";
export { NsbBadge } from "./badge";
export { NsbStatusDot, type StatusTone } from "./status-dot";
export { NsbTooltip, TOOLTIP_DELAY_MS } from "./tooltip";
export { NsbToast, NsbToaster, toast, TOAST_MS, type ToastTone, type ToastOptions, type ToastAction } from "./toast";
export { NsbBanner, type BannerTone } from "./banner";
export { NsbProgress } from "./progress";
export { NsbStep, type StepStatus } from "./step";
export { NsbSkeleton } from "./skeleton";
export { NsbSparkline } from "./sparkline";
export { NsbDialog } from "./dialog";
export { NsbMenu, type MenuItem, type MenuEntry } from "./menu";
export { NsbSheet } from "./sheet";
export type { CloseDetail } from "./internal/overlay";
export { NsbTabs, type TabItem } from "./tabs";
export { NsbNavList, NsbNavItem, type NavVariant } from "./nav-list";
export { NsbTable, type TableColumn, type TableRow, type TableCell, type SelectionDetail } from "./table";

/** Every tag this kit defines (kept in sync by tests/gallery.test.ts). */
export const KIT_TAGS: readonly string[] = [
  "nsb-button",
  "nsb-icon-button",
  "nsb-text-field",
  "nsb-select",
  "nsb-combobox",
  "nsb-switch",
  "nsb-checkbox",
  "nsb-segmented",
  "nsb-slider",
  "nsb-shortcut-field",
  "nsb-card",
  "nsb-section",
  "nsb-disclosure",
  "nsb-divider",
  "nsb-splitter",
  "nsb-row",
  "nsb-chip",
  "nsb-badge",
  "nsb-status-dot",
  "nsb-tooltip",
  "nsb-toast",
  "nsb-toaster",
  "nsb-banner",
  "nsb-progress",
  "nsb-step",
  "nsb-skeleton",
  "nsb-sparkline",
  "nsb-dialog",
  "nsb-menu",
  "nsb-sheet",
  "nsb-tabs",
  "nsb-nav-list",
  "nsb-nav-item",
  "nsb-table"
];
