// Test-only (e2e/kit-rows.spec.ts): registers the kit controls the fixture
// page uses, the same per-component entries the app imports.
import "@nanosandbox/ui/tokens.css";
import "@nanosandbox/ui/card";
import "@nanosandbox/ui/row";
import "@nanosandbox/ui/segmented";
import "@nanosandbox/ui/select";
import "@nanosandbox/ui/slider";
import "@nanosandbox/ui/switch";
import "@nanosandbox/ui/text-field";

const perm = document.querySelector("nsb-select");
if (perm) {
  perm.options = ["default", "accept-edits", "allow-all"].map((p) => ({ value: p, label: p }));
  perm.value = "default";
}
const cursor = document.querySelector("nsb-segmented");
if (cursor) {
  cursor.options = ["Block", "Bar", "Underline"].map((c) => ({ value: c.toLowerCase(), label: c }));
  cursor.value = "block";
}
document.body.dataset.ready = "true";
