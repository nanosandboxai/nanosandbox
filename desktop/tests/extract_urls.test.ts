// Mirrors the URL cases in src/tui/terminal.rs (`mod tests`): the desktop
// terminal must detect sign-in links exactly as the TUI does.
import { describe, expect, it } from "vitest";
import {
  AUTH_DOMAINS,
  deviceCodeUrlIsComplete,
  extractUrls,
  isAuthUrl,
  isDeviceCodeUrl,
  offerableAuthUrls,
  urlDedupKey
} from "../src/urls";

describe("extractUrls", () => {
  it("simple", () => {
    const { urls } = extractUrls("Visit https://claude.ai/oauth/authorize?code=true to sign in", "");
    expect(urls).toEqual(["https://claude.ai/oauth/authorize?code=true"]);
  });

  it("no urls", () => {
    expect(extractUrls("No URLs here, just text", "").urls).toEqual([]);
  });

  it("multiple", () => {
    const { urls } = extractUrls("First: https://example.com/a then https://example.com/b end", "");
    expect(urls).toEqual(["https://example.com/a", "https://example.com/b"]);
  });

  it("strips trailing punctuation", () => {
    expect(extractUrls("See https://example.com/path. More text", "").urls).toEqual(["https://example.com/path"]);
  });

  it("stops at an ANSI escape", () => {
    expect(extractUrls("https://claude.ai/oauth\x1b[0m rest", "").urls).toEqual(["https://claude.ai/oauth"]);
  });

  it("cross chunk", () => {
    const a = extractUrls("Click here: https://claude.ai/oa", "");
    const b = extractUrls("uth/authorize?code=true to sign in", a.buffer);
    const all = [...a.urls, ...b.urls];
    expect(all.some((u) => u.includes("https://claude.ai/oauth/authorize?code=true"))).toBe(true);
  });

  it("long oauth url", () => {
    const url =
      "https://claude.ai/oauth/authorize?code=true&client_id=9d1c250a-e61b-44d9-88ed-5944d1962f5e&response_type=code&redirect_uri=https%3A%2F%2Fplatform.claude.com%2Foauth%2Fcode%2Fcallback&scope=org%3Acreate_api_key";
    const { urls } = extractUrls(`Browser didn't open? Use the url below to sign in\n\n${url}\n\nPaste code here`, "");
    expect(urls).toHaveLength(1);
    expect(urls[0].startsWith("https://claude.ai/oauth/authorize")).toBe(true);
  });

  it("rejoins PTY line wraps", () => {
    const data =
      "Browser didn't open? Use the url below to sign in (c to copy)\r\n\r\nhttps://claude.ai/oauth/authorize?code=true&client_id=9d1c250a-e61b-44d9-88ed-5944d1962f5e&response\r\n_type=code&redirect_uri=https%3A%2F%2Fplatform.claude.com%2Foauth%2Fcode%2Fcallback&scope=org%3Acre\r\nate_api_key+user%3Aprofile&code_challenge=abc123&state=xyz789\r\n\r\nPaste code here if prompted >";
    const { urls } = extractUrls(data, "");
    expect(urls).toHaveLength(1);
    expect(urls[0]).toContain("redirect_uri=");
    expect(urls[0]).toContain("state=xyz789");
  });

  it("skips a nested redirect_uri", () => {
    const data =
      "https://claude.ai/oauth/authorize?code=true&redirect_uri=https://platform.claude.com/oauth/code/callback&scope=org\r\n\r\n";
    const { urls } = extractUrls(data, "");
    expect(urls).toHaveLength(1);
    expect(urls[0].startsWith("https://claude.ai/oauth/authorize")).toBe(true);
  });

  it("does not split out a nested URL across chunks", () => {
    const a = extractUrls(
      "https://claude.ai/oauth/authorize?code=true&client_id=abc&response_type=code&redirect_uri=",
      ""
    );
    const b = extractUrls(
      "https://platform.claude.com/oauth/code/callback&scope=org&state=xyz\r\n\r\nPaste code >",
      a.buffer
    );
    expect([...a.urls, ...b.urls].some((u) => u.startsWith("https://platform.claude.com"))).toBe(false);
  });

  it("defers at a line-wrap boundary", () => {
    const a = extractUrls("https://claude.ai/oauth/authorize?code=true&response\r\n", "");
    expect(a.urls).toEqual([]);
    const b = extractUrls("_type=code&state=xyz789\r\n\r\nPaste code >", a.buffer);
    expect(b.urls).toHaveLength(1);
    expect(b.urls[0]).toContain("response_type=code");
    expect(b.urls[0]).toContain("state=xyz789");
  });

  it("defers at the end of data", () => {
    const a = extractUrls("https://example.com/pa", "");
    expect(a.urls).toEqual([]);
    const b = extractUrls("th?q=1 rest of text", a.buffer);
    expect(b.urls).toEqual(["https://example.com/path?q=1"]);
  });

  it("large chunk ending at redirect_uri=", () => {
    const chunk1 =
      "Welcome to sandbox\r\nroot@localhost:~# claude\r\n" +
      "\x1b[?2004h\x1b[38;5;141m" +
      "A".repeat(400) +
      "\r\nBrowser didn't open? Use the url below to sign in\r\n\r\n" +
      "https://claude.ai/oauth/authorize?code=true&client_id=9d1c250a-e61b-44d9-88ed-5944d1962f5e&response_type=code&redirect_uri=";
    const a = extractUrls(chunk1, "");
    const b = extractUrls(
      "https://platform.claude.com/oauth/code/callback&scope=org%3Acreate_api_key+user%3Aprofile&code_challenge=abc&state=xyz\r\n\r\nPaste code here if prompted >",
      a.buffer
    );
    expect(b.urls.some((u) => u.startsWith("https://platform.claude.com"))).toBe(false);
  });

  it("caps the carried buffer", () => {
    const { buffer } = extractUrls("x".repeat(5000), "");
    expect(buffer).toHaveLength(2048);
  });
});

describe("urlDedupKey", () => {
  it("auth URLs dedup by host only", () => {
    const truncated = "https://auth.openai.com/ous";
    const full = "https://auth.openai.com/oauth/authorize?client_id=abc&scope=openid";
    expect(urlDedupKey(truncated)).toBe(urlDedupKey(full));
    expect(urlDedupKey(full)).toBe("https://auth.openai.com");
  });

  it("non-auth URLs keep the path", () => {
    expect(urlDedupKey("https://example.com/page1?q=1")).not.toBe(urlDedupKey("https://example.com/page2?q=2"));
    expect(urlDedupKey("https://example.com/page1?q=1")).toBe("https://example.com/page1");
  });

  it("every auth domain is host-only", () => {
    for (const d of AUTH_DOMAINS) {
      expect(urlDedupKey(`https://${d}/some/path?param=val`)).toBe(`https://${d}`);
    }
  });
});

describe("isAuthUrl", () => {
  it("cursor domains", () => {
    expect(isAuthUrl("https://cursor.com/loginlink?user_code=ABCD-1234")).toBe(true);
    expect(isAuthUrl("https://www.cursor.com/auth?client_id=123")).toBe(true);
    expect(isAuthUrl("https://authenticator.cursor.sh/authorize?code=abc")).toBe(true);
    expect(isAuthUrl("https://cursor.sh/device?code=xyz")).toBe(true);
    expect(isAuthUrl("https://other-cursor.com/login")).toBe(false);
  });

  it("covers every built-in agent", () => {
    for (const d of [
      "accounts.google.com",
      "oauth2.googleapis.com",
      "block.github.io",
      "goose.ai",
      "opencode.ai",
      "auth.opencode.ai",
      "charm.sh",
      "crush.ai",
      "aider.chat"
    ]) {
      expect(isAuthUrl(`https://${d}/authorize?code=abc`)).toBe(true);
    }
  });

  it("ignores a port and rejects http", () => {
    expect(isAuthUrl("https://claude.ai:443/x")).toBe(true);
    expect(isAuthUrl("http://claude.ai/x")).toBe(false);
  });
});

describe("device-code URLs", () => {
  it("isDeviceCodeUrl", () => {
    expect(isDeviceCodeUrl("https://github.com/login/device")).toBe(true);
    expect(isDeviceCodeUrl("https://cursor.com/loginlink")).toBe(true);
    expect(isDeviceCodeUrl("https://example.com/device")).toBe(true);
    expect(isDeviceCodeUrl("https://example.com/login/device/")).toBe(true);
    expect(isDeviceCodeUrl("https://cursor.com/loginlink?user_code=ABCD")).toBe(true);
    expect(isDeviceCodeUrl("https://cursor.com/settings")).toBe(false);
    expect(isDeviceCodeUrl("https://cursor.com/")).toBe(false);
    expect(isDeviceCodeUrl("http://cursor.com/loginlink")).toBe(false);
  });

  it("codex", () => {
    expect(isDeviceCodeUrl("https://auth.openai.com/codex/device")).toBe(true);
    expect(isDeviceCodeUrl("https://auth.openai.com/codex/device?user_code=ABCD")).toBe(true);
  });

  it("deviceCodeUrlIsComplete", () => {
    expect(deviceCodeUrlIsComplete("https://auth.openai.com/codex/device")).toBe(true);
    expect(deviceCodeUrlIsComplete("https://github.com/login/device")).toBe(true);
    expect(deviceCodeUrlIsComplete("https://cursor.com/loginlink")).toBe(false);
    expect(deviceCodeUrlIsComplete("https://cursor.com/loginlink?user_code=ABCD")).toBe(true);
    expect(deviceCodeUrlIsComplete("https://auth.openai.com/oauth/authorize")).toBe(false);
  });
});

describe("offerableAuthUrls", () => {
  it("keeps sign-in URLs with a query or a complete device page", () => {
    expect(
      offerableAuthUrls([
        "https://claude.ai/oauth/authorize?code=true",
        "https://claude.ai/oauth/authoriz",
        "https://github.com/login/device",
        "https://cursor.com/loginlink",
        "https://example.com/a?b=c"
      ])
    ).toEqual(["https://claude.ai/oauth/authorize?code=true", "https://github.com/login/device"]);
  });
});
