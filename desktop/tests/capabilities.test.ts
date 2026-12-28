import { readFileSync } from "node:fs";
import { join, relative, sep } from "node:path";
import ts from "typescript";
import { describe, expect, it } from "vitest";

const root = join(__dirname, "..");
/** What of the Tauri API the UI may use, and the commands each part sends. */
const api = JSON.parse(readFileSync(join(__dirname, "tauri-api.json"), "utf8")) as { uses: Record<string, string[]> };

/** `window.Window.close` for a function, method or class of `@tauri-apps/*`. */
function nameOf(symbol: ts.Symbol): string | null {
  const what = symbol.declarations?.[0];
  const file = what?.getSourceFile().fileName.match(/@tauri-apps\/(?:api|plugin-([a-z-]+))\/(?:.*\/)?([\w-]+)\.d\.ts$/);
  if (!what || !file) return null;
  if (!(symbol.flags & (ts.SymbolFlags.Function | ts.SymbolFlags.Method | ts.SymbolFlags.Class))) return null;
  const owner = ts.isClassDeclaration(what.parent) && what.parent.name ? [what.parent.name.text] : [];
  return [file[1] ?? file[2], ...owner, symbol.name].join(".");
}

/** Every use in `src`, by its type: however it is imported or passed on. */
function uses(): Map<string, string> {
  const config = ts.getParsedCommandLineOfConfigFile(join(root, "tsconfig.json"), {}, {
    ...ts.sys,
    onUnRecoverableConfigFileDiagnostic: (d) => {
      throw new Error(ts.flattenDiagnosticMessageText(d.messageText, "\n"));
    }
  })!;
  // The compiler names files with `/` on every system.
  const src = join(root, "src").split(sep).join("/") + "/";
  const files = config.fileNames.filter((f) => f.startsWith(src));
  const program = ts.createProgram(files, config.options);
  const checker = program.getTypeChecker();
  const found = new Map<string, string>();
  for (const file of program.getSourceFiles().filter((f) => f.fileName.startsWith(src))) {
    const visit = (node: ts.Node): void => {
      if (ts.isImportDeclaration(node) || ts.isTypeNode(node)) return;
      if (ts.isIdentifier(node)) {
        let symbol = checker.getSymbolAtLocation(node);
        if (symbol && symbol.flags & ts.SymbolFlags.Alias) symbol = checker.getAliasedSymbol(symbol);
        const name = symbol && nameOf(symbol);
        if (name) found.set(name, relative(root, file.fileName));
      }
      // A command sent by hand.
      if (ts.isStringLiteralLike(node) && node.text.startsWith("plugin:")) found.set(node.text, relative(root, file.fileName));
      ts.forEachChild(node, visit);
    };
    visit(file);
  }
  return found;
}

describe("the Tauri API", () => {
  // The window may send only what `src-tauri/capabilities/default.json` grants, and the
  // rest is not even in the app (`removeUnusedCommands`). That the commands listed are
  // granted is checked in Rust (`window_menu.rs`), where the grants are known.
  it("is used by the UI only as tests/tauri-api.json says", () => {
    const found = uses();
    const unknown = [...found].filter(([name]) => !(name in api.uses));
    expect(unknown, "add it to tests/tauri-api.json with the commands it sends, and grant them").toEqual([]);
    expect(Object.keys(api.uses).filter((name) => !found.has(name)), "no longer used: take it out, and its grant").toEqual([]);
  }, 60_000); // It type-checks the whole UI: about 5 s on a Mac.
});
