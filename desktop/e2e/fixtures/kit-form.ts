// Test-only (e2e/kit-form.spec.ts): registers the kit controls the fixture
// page uses, the same per-component entries the app imports.
import "@nanosandbox/ui/tokens.css";
import "@nanosandbox/ui/select";
import "@nanosandbox/ui/text-field";

const agent = document.querySelector("nsb-select");
if (agent) {
  agent.label = "Agent";
  agent.options = [
    { value: "claude", label: "Claude Code" },
    { value: "codex", label: "Codex" }
  ];
}
for (const field of document.querySelectorAll("nsb-text-field")) field.label = field.id;
document.querySelector<HTMLElement>("#drag")?.addEventListener("dragstart", (e) => e.dataTransfer?.setData("text/plain", "5x6"));
document.body.dataset.ready = "true";
