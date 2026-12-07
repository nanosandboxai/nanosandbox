// Sign-in URL detection for terminal output. A port of the TUI's logic in
// src/tui/terminal.rs (`extract_urls`, `is_auth_url`, `is_device_code_url`,
// `device_code_url_is_complete`, `url_dedup_key`); tests/extract_urls.test.ts
// mirrors that file's cases. Keep the two in sync.

/** Characters of trailing output carried between chunks (TUI: bytes). */
export const URL_BUFFER_SIZE = 2048;

/** Known OAuth/sign-in hosts of the supported agents (TUI `AUTH_DOMAINS`). */
export const AUTH_DOMAINS: readonly string[] = [
  "claude.com",
  "www.claude.com",
  "claude.ai",
  "www.claude.ai",
  "platform.claude.com",
  "auth.anthropic.com",
  "console.anthropic.com",
  "auth.openai.com",
  "login.live.com",
  "login.microsoftonline.com",
  "authenticator.cursor.sh",
  "cursor.sh",
  "cursor.com",
  "www.cursor.com",
  "accounts.google.com",
  "oauth2.googleapis.com",
  "block.github.io",
  "goose.ai",
  "opencode.ai",
  "auth.opencode.ai",
  "charm.sh",
  "crush.ai",
  "aider.chat",
  "github.com"
];

const DEVICE_CODE_PATHS: readonly string[] = ["/login/device", "/loginlink", "/codex/device", "/device"];

const URL_CHAR = /^[A-Za-z0-9\-._~:/?#[\]@!$&'()*+,;=%]$/;

function isUrlChar(c: string): boolean {
  return URL_CHAR.test(c);
}

const STOP_CHARS = new Set(["\x1b", "\x07", '"', "'", "<", ">", " ", "\t"]);

export interface ExtractedUrls {
  urls: string[];
  /** Trailing output to pass as `prev` with the next chunk. */
  buffer: string;
}

function trailing(data: string): string {
  return data.length >= URL_BUFFER_SIZE ? data.slice(data.length - URL_BUFFER_SIZE) : data;
}

/**
 * Extract complete `https://` URLs from terminal output. `prev` is the buffer
 * returned with the previous chunk, so URLs split across chunks are found.
 * PTY line wraps (a single `\r\n` between URL characters) are rejoined; a URL
 * that runs to the end of the data is deferred to the next call.
 */
export function extractUrls(data: string, prev: string): ExtractedUrls {
  const combined = prev + data;
  // Fast path for the hot output stream: no URL start, nothing to defer.
  if (!combined.includes("https://")) return { urls: [], buffer: trailing(data) };

  const chars = Array.from(combined);
  const urls: string[] = [];
  let searchStart = 0;
  let deferredStart: number | null = null;

  while (searchStart < chars.length) {
    const remaining = chars.slice(searchStart).join("");
    const pos = remaining.indexOf("https://");
    if (pos < 0) break;
    const urlStart = searchStart + Array.from(remaining.slice(0, pos)).length;

    // A nested URL as a query value (`redirect_uri=https://…`) is not its own URL.
    if (urlStart > 0 && chars[urlStart - 1] === "=") {
      searchStart = urlStart + 8;
      continue;
    }

    let url = "";
    let i = urlStart;
    let complete = true;
    while (i < chars.length) {
      const c = chars[i];
      if (c === "\r" || c === "\n") {
        let j = i;
        let newlines = 0;
        while (j < chars.length && (chars[j] === "\r" || chars[j] === "\n")) {
          if (chars[j] === "\n") newlines += 1;
          j += 1;
        }
        if (newlines > 1) break; // paragraph break
        if (j >= chars.length) {
          complete = false; // may be a PTY wrap: wait for more
          break;
        }
        if (isUrlChar(chars[j])) {
          i = j; // PTY line wrap: skip it
          continue;
        }
        break;
      }
      if (STOP_CHARS.has(c)) break;
      url += c;
      i += 1;
    }
    if (i >= chars.length) complete = false;

    while (/[.,)\];]$/.test(url)) url = url.slice(0, -1);

    if (!complete) {
      deferredStart = urlStart;
      break;
    }
    if (url.length > 10) urls.push(url);
    searchStart = i;
  }

  let buffer: string;
  if (deferredStart !== null) {
    const tail = chars.slice(deferredStart).join("");
    buffer = tail.length > URL_BUFFER_SIZE ? trailing(data) : tail;
  } else {
    buffer = trailing(data);
  }
  return { urls, buffer };
}

function hostOf(afterScheme: string): string {
  return afterScheme.split(/[/?#]/)[0].split(":")[0];
}

/** Whether `url` is on a known sign-in host (only these are offered to open). */
export function isAuthUrl(url: string): boolean {
  if (!url.startsWith("https://")) return false;
  const host = hostOf(url.slice(8)).toLowerCase();
  return AUTH_DOMAINS.includes(host);
}

/** Whether `url` is a device-code flow page (complete without a query). */
export function isDeviceCodeUrl(url: string): boolean {
  if (!url.startsWith("https://")) return false;
  const afterScheme = url.slice(8);
  const slash = afterScheme.indexOf("/");
  if (slash < 0) return false;
  const path = afterScheme.slice(slash).split(/[?#]/)[0].toLowerCase();
  return DEVICE_CODE_PATHS.some((p) => path === p || path.startsWith(`${p}/`));
}

/**
 * Whether a device-code URL is complete enough to open: GitHub/Codex show the
 * code on the page; Cursor's `/loginlink` carries it in the query.
 */
export function deviceCodeUrlIsComplete(url: string): boolean {
  if (!isDeviceCodeUrl(url)) return false;
  if (url.includes("/login/device") || url.includes("/codex/device")) return true;
  return url.includes("?");
}

/** Dedup key: host only for sign-in hosts, else scheme + host + path. */
export function urlDedupKey(url: string): string {
  if (!url.startsWith("https://")) {
    const cut = url.search(/[?#]/);
    return cut < 0 ? url : url.slice(0, cut);
  }
  const host = url.slice(8).split(/[/?#:]/)[0];
  if (AUTH_DOMAINS.includes(host.toLowerCase())) return `https://${host}`;
  const cut = url.search(/[?#]/);
  return cut < 0 ? url : url.slice(0, cut);
}

/**
 * The sign-in URLs worth offering from `urls` (TUI rule): on a known sign-in
 * host, and either carrying a query or a device-code page that is complete.
 */
export function offerableAuthUrls(urls: readonly string[]): string[] {
  return urls.filter((u) => isAuthUrl(u) && (u.includes("?") || deviceCodeUrlIsComplete(u)));
}
