// version.mjs — the SDK's own release version, read from the package manifest.
import { readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const __dirname = dirname(fileURLToPath(import.meta.url));

let cached = null;

// The release version, kept in sync by scripts/set-sdk-version.sh; used when
// package.json cannot be read.
function releaseVersion() {
  return "0.3.0";
}

/** The SDK version (`package.json` `version`; the release version if unreadable). */
export function sdkVersion() {
  if (cached) return cached;
  cached = releaseVersion();
  try {
    const pkg = JSON.parse(readFileSync(join(__dirname, "..", "package.json"), "utf8"));
    if (pkg && typeof pkg.version === "string" && pkg.version) cached = pkg.version;
  } catch {
    // not installed / manifest unreadable
  }
  return cached;
}
