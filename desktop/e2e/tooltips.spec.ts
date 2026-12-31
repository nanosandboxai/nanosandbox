import { expect, test, type Page } from "@playwright/test";
import { openScreen } from "./support/app";
import type { StubScreen } from "./support/ipc-stub";

// Every button that shows only an icon says what it does: a tooltip on hover
// and on keyboard focus (src/components/nsb-title-tooltips.ts).

const SCREENS: StubScreen[] = ["ws", "ws-grid", "sb", "new", "skills", "mcp", "secrets", "vol", "artifacts", "settings"];

const VIEW: Partial<Record<StubScreen, string>> = {
  sb: "nsb-sandboxes",
  new: "nsb-new-agent",
  skills: "nsb-skills",
  mcp: "nsb-mcp",
  secrets: "nsb-secrets",
  vol: "nsb-volumes",
  artifacts: "nsb-artifacts",
  settings: "nsb-settings"
};

/** The visible buttons without text that have no tooltip, or (when they are on) one of over three words, as `host > button: name`. */
function unnamed(page: Page): Promise<string[]> {
  return page.evaluate(() => {
    const found: string[] = [];
    const walk = (root: Document | ShadowRoot) => {
      for (const el of root.querySelectorAll<HTMLElement>("*")) {
        if (el.shadowRoot) walk(el.shadowRoot);
        if (el.localName !== "button" && el.getAttribute("role") !== "button") continue;
        const host = (el.getRootNode() as ShadowRoot).host as HTMLElement | undefined;
        if (el.getClientRects().length === 0 || el.innerText.trim() || (["nsb-button", "nsb-nav-item"].includes(host?.localName ?? "") && host?.innerText.trim())) continue;
        let titled = false;
        const words = el.title.split(" · ")[0].replace(/ \([^)]*\)$/, "");
        if (words.split(" ").length > 3 && !(el as HTMLButtonElement).disabled) found.push(`${host?.localName ?? "page"} > ${el.className}: too long: ${words}`);
        for (let at: Node | null = el; at && !titled; at = at.parentNode ?? (at as ShadowRoot).host ?? null) {
          titled = at instanceof HTMLElement && (at.title !== "" || at.localName === "nsb-tooltip" || (at.localName === "nsb-button" && at.hasAttribute("icon-only")));
        }
        if (!titled) found.push(`${host?.localName ?? "page"} > ${el.className}: ${el.getAttribute("aria-label") ?? ""}`);
      }
    };
    walk(document);
    return [...new Set(found)];
  });
}

for (const screen of SCREENS) {
  test(`every icon button has a tooltip: ${screen}`, async ({ page }) => {
    await openScreen(page, screen);
    const view = page.locator(VIEW[screen] ?? "nsb-workspace");
    await expect(view.getByRole("button").first()).toBeVisible();
    // (What the page reads comes a moment later.)
    await page.waitForTimeout(500);
    expect(await unnamed(page)).toEqual([]);
  });
}

test("the tooltip shows on hover, hides on a press, and gives the title back", async ({ page }) => {
  await openScreen(page, "ws");
  const tip = page.locator("nsb-title-tooltips").getByRole("tooltip");
  const account = page.locator("nsb-rail").getByRole("button", { name: "Account and settings" });
  await account.hover();
  await expect(tip).toHaveText("Account and settings");
  await expect(account).toHaveAttribute("title", "");
  await page.mouse.down();
  await expect(tip).toHaveCount(0);
  await page.mouse.up();
  await page.keyboard.press("Escape");
  await page.mouse.move(600, 5);
  await expect(account).toHaveAttribute("title", "Account and settings");

  // Tab shows it at once.
  await account.focus();
  await page.keyboard.press("Tab");
  await expect(tip).toHaveText(/\w/);
});
