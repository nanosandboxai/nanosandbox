import type { BarIconName } from "./components/icons";

/** What a panel shows of its sandbox. */
export type PaneView = "agent" | "shell" | "files" | "logs";

/** The views in the bar of a panel, each with the runtime capability it needs. */
export const PANE_VIEWS: readonly { value: PaneView; label: string; icon: BarIconName; cap: string | null }[] = [
  { value: "agent", label: "Agent", icon: "chat", cap: null },
  { value: "shell", label: "Shell", icon: "term", cap: "exec_pty" },
  { value: "files", label: "Files", icon: "folder", cap: "fs" },
  { value: "logs", label: "Logs", icon: "lines", cap: "logs" }
];

/** Added to a pane's id, it names the session of its shell (pty.rs `SHELL_BIT`). */
export const SHELL_KEY = 2 ** 31;
