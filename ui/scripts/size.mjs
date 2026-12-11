// Size gate: gzip every built file of the kit (Lit is external), i.e. the
// minified library build and the minified tokens stylesheet, as an app's
// production build ships them, and fail when the total exceeds the budget.
import { readFileSync, readdirSync } from "node:fs";
import { join } from "node:path";
import { gzipSync } from "node:zlib";

const BUDGET = 32 * 1024;
const root = new URL("..", import.meta.url).pathname;
const files = readdirSync(join(root, "dist"))
  .filter((f) => /\.(m?js|css)$/.test(f))
  .map((f) => join("dist", f));
if (!files.some((f) => f.endsWith("tokens.css"))) throw new Error("size gate: dist/tokens.css missing");

let total = 0;
for (const f of files) {
  const gz = gzipSync(readFileSync(join(root, f)), { level: 9 }).length;
  total += gz;
  console.log(`  ${f}  ${(gz / 1024).toFixed(2)} KB gz`);
}
console.log(`kit size: ${(total / 1024).toFixed(2)} KB gz (budget ${BUDGET / 1024} KB, Lit excluded)`);
if (total > BUDGET) {
  console.error("size gate failed: the kit is over budget");
  process.exit(1);
}
