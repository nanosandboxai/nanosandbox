import { describe, expect, it, vi } from "vitest";
import type { ImagePullEvent } from "../src/ipc/bindings/ImagePullEvent";
import type { ImageRow } from "../src/ipc/bindings/ImageRow";

const MIB = 1024 ** 2;
const GIB = 1024 ** 3;
const DAY = 86_400_000;
const NOW = Date.now();

function image(name: string, tag: string, bytes: number, used_by: string[], days: number): ImageRow {
  const reference = name.includes("/") ? `${name}:${tag}` : `docker.io/library/${name}:${tag}`;
  return { reference, name, tag, digest: "sha256:d", size_bytes: bytes, pulled_at_ms: NOW - days * DAY, used_by, used_by_unknown: false };
}

const IMAGES: ImageRow[] = [
  image("ghcr.io/nanosandboxai/claude", "latest", 1.2 * GIB, ["claude-a"], 2),
  image("node", "22-alpine", 142 * MIB, ["web", "web-2"], 7),
  image("ubuntu", "24.04", 78 * MIB, [], 21)
];

const ipc = vi.hoisted(() => ({
  calls: [] as unknown[][],
  pulls: [] as ((ev: ImagePullEvent) => void)[],
  removeError: null as unknown
}));

vi.mock("../src/ipc/client", async (importOriginal) => {
  const real = await importOriginal<typeof import("../src/ipc/client")>();
  return {
    ...real,
    imageList: async () => {
      ipc.calls.push(["imageList"]);
      return IMAGES;
    },
    imagePull: async (reference: string, onEvent: (ev: ImagePullEvent) => void) => {
      ipc.calls.push(["imagePull", reference]);
      ipc.pulls.push(onEvent);
      return { id: ipc.pulls.length };
    },
    imagePullCancel: async (h: { id: number }) => {
      ipc.calls.push(["imagePullCancel", h.id]);
    },
    imageRemove: async (reference: string, force: boolean) => {
      ipc.calls.push(["imageRemove", reference, force]);
      if (ipc.removeError) throw ipc.removeError;
    },
    imagePrune: async () => {
      ipc.calls.push(["imagePrune"]);
      return { removed: ["docker.io/library/ubuntu:24.04"], freed_bytes: 78 * MIB };
    }
  };
});

await import("../src/components/nsb-images");
const lib = await import("../src/images");

type Lit = HTMLElement & { updateComplete: Promise<boolean> };

async function settle(el: Lit): Promise<void> {
  await new Promise((r) => setTimeout(r, 0));
  await el.updateComplete;
}

const text = (el: Element) => (el.shadowRoot?.textContent ?? "").replace(/\s+/g, " ").trim();

async function mount(caps: string[] = ["lifecycle", "images"]) {
  ipc.calls = [];
  ipc.pulls = [];
  ipc.removeError = null;
  const el = document.createElement("nsb-images");
  el.capabilities = caps;
  document.body.append(el);
  await settle(el);
  await settle(el);
  return el;
}

function button(el: Element, selector: string): HTMLButtonElement {
  const b = el.shadowRoot?.querySelector<HTMLButtonElement>(selector);
  if (!b) throw new Error(`no ${selector}`);
  return b;
}

function buttonByText(el: Element, label: string): HTMLButtonElement {
  const b = [...(el.shadowRoot?.querySelectorAll<HTMLButtonElement>("button") ?? [])].find((x) => x.textContent?.trim() === label);
  if (!b) throw new Error(`no button ${label}`);
  return b;
}

describe("nsb-images with the images capability", () => {
  it("renders_the_sketch_table_without_the_banner", async () => {
    const el = await mount();
    const head = [...(el.shadowRoot?.querySelectorAll("th") ?? [])].map((t) => t.textContent);
    expect(head).toEqual(["Image", "Tag", "Size", "Used by", "Pulled", ""]);
    expect(el.shadowRoot?.querySelector(".sub")?.textContent).toBe("3 cached · 1.4 GB");
    const rows = [...(el.shadowRoot?.querySelectorAll("tbody tr") ?? [])].map((r) =>
      [...r.querySelectorAll("td")].slice(0, 5).map((td) => td.textContent?.trim())
    );
    expect(rows).toEqual([
      ["ghcr.io/nanosandboxai/claude", "latest", "1.2 GB", "1 sandbox", "2d ago"],
      ["node", "22-alpine", "142 MB", "2 sandboxes", "1w ago"],
      ["ubuntu", "24.04", "78 MB", "unused", "3w ago"]
    ]);
    expect(el.shadowRoot?.querySelector("tbody tr td b")).not.toBeNull();
    expect(el.shadowRoot?.querySelector("tbody tr td.mono")?.textContent).toBe("latest");
    expect(el.shadowRoot?.querySelector(".banner")).toBeNull();
    expect(text(el)).not.toContain("Preview");
    el.remove();
  });

  it("pull_opens_a_reference_input_and_shows_progress_then_reloads", async () => {
    const el = await mount();
    buttonByText(el, "Pull image").click();
    await el.updateComplete;
    const input = el.shadowRoot?.querySelector<HTMLInputElement>('input[aria-label="Image reference"]');
    expect(input).not.toBeNull();

    el.reference = "bad ref";
    await el.startPull(el.reference);
    expect(el.error).toContain("not an image reference");
    expect(ipc.calls.some((c) => c[0] === "imagePull")).toBe(false);

    el.reference = "alpine:3.20";
    await el.startPull(el.reference);
    expect(ipc.calls).toContainEqual(["imagePull", "alpine:3.20"]);
    ipc.pulls[0]({ kind: "Progress", layer: "l1", current: 5 * MIB, total: 10 * MIB, done: false });
    ipc.pulls[0]({ kind: "Progress", layer: "l2", current: 10 * MIB, total: 10 * MIB, done: true });
    await el.updateComplete;
    expect(text(el)).toContain("Pulling alpine:3.20 · 1/2 layers · 15 MB / 20 MB");
    // Pull and Prune are disabled while a pull runs.
    expect(buttonByText(el, "Prune unused").disabled).toBe(true);

    ipc.calls = [];
    ipc.pulls[0]({ kind: "End", error: null, cancelled: false });
    await vi.waitFor(() => expect(ipc.calls).toContainEqual(["imageList"]));
    await settle(el);
    expect(text(el)).toContain("Pulled alpine:3.20.");
    el.remove();
  });

  it("cancel_hangs_up_the_pull_and_leaving_the_page_cancels_too", async () => {
    const el = await mount();
    await el.startPull("alpine:3.20");
    await el.updateComplete;
    buttonByText(el, "Cancel").click();
    await vi.waitFor(() => expect(ipc.calls).toContainEqual(["imagePullCancel", 1]));
    ipc.pulls[0]({ kind: "End", error: null, cancelled: true });
    await settle(el);
    expect(text(el)).toContain("cancelled; nothing was kept");

    await el.startPull("node:22");
    el.remove();
    await vi.waitFor(() => expect(ipc.calls).toContainEqual(["imagePullCancel", 2]));
  });

  it("a_failed_pull_says_why", async () => {
    const el = await mount();
    await el.startPull("nope:1");
    ipc.pulls[0]({ kind: "End", error: "manifest unknown", cancelled: false });
    await settle(el);
    expect(text(el)).toContain("Pull of nope:1 failed: manifest unknown");
    el.remove();
  });

  it("repull_starts_a_pull_of_the_row", async () => {
    const el = await mount();
    button(el, 'button[aria-label="Pull docker.io/library/node:22-alpine again"]').click();
    await vi.waitFor(() => expect(ipc.calls).toContainEqual(["imagePull", "docker.io/library/node:22-alpine"]));
    el.remove();
  });

  it("remove_confirms_first_and_forces_only_when_used", async () => {
    const el = await mount();
    button(el, 'button[aria-label="Remove docker.io/library/ubuntu:24.04"]').click();
    await el.updateComplete;
    expect(text(el)).toContain("Remove image ubuntu:24.04?");
    expect(ipc.calls.some((c) => c[0] === "imageRemove")).toBe(false);
    button(el, ".dialog .btn.danger").click();
    await vi.waitFor(() => expect(ipc.calls).toContainEqual(["imageRemove", "docker.io/library/ubuntu:24.04", false]));
    await settle(el);

    button(el, 'button[aria-label="Remove docker.io/library/node:22-alpine"]').click();
    await el.updateComplete;
    expect(text(el)).toContain("It is used by web, web-2");
    expect(button(el, ".dialog .btn.danger").textContent).toBe("Remove anyway");
    button(el, ".dialog .btn.danger").click();
    await vi.waitFor(() => expect(ipc.calls).toContainEqual(["imageRemove", "docker.io/library/node:22-alpine", true]));
    el.remove();
  });

  it("an_in_use_conflict_is_surfaced", async () => {
    const el = await mount();
    ipc.removeError = { code: "Conflict", message: "image 'docker.io/library/node:22-alpine' is used by running sandbox(es): web" };
    button(el, 'button[aria-label="Remove docker.io/library/node:22-alpine"]').click();
    await el.updateComplete;
    button(el, ".dialog .btn.danger").click();
    await vi.waitFor(() => expect(text(el)).toContain("is used by running sandbox(es): web"));
    expect(el.shadowRoot?.querySelector(".notice")?.getAttribute("role")).toBe("alert");
    el.remove();
  });

  it("prune_confirms_with_the_unused_images_then_reports", async () => {
    const el = await mount();
    buttonByText(el, "Prune unused").click();
    await el.updateComplete;
    expect(text(el)).toContain("Prune 1 unused image?");
    expect(text(el)).toContain("ubuntu:24.04 (78 MB)");
    expect(ipc.calls.some((c) => c[0] === "imagePrune")).toBe(false);
    button(el, ".dialog .btn.danger").click();
    await vi.waitFor(() => expect(ipc.calls).toContainEqual(["imagePrune"]));
    await settle(el);
    expect(text(el)).toContain("Removed 1 image · freed 78 MB.");
    el.remove();
  });
});

describe("nsb-images without the images capability", () => {
  it("shows_the_preview_banner_and_calls_nothing", async () => {
    const el = await mount(["lifecycle", "volumes"]);
    const banner = el.shadowRoot?.querySelector(".banner");
    expect(banner?.textContent?.replace(/\s+/g, " ")).toContain("Preview — needs the images protocol capability");
    expect(el.shadowRoot?.querySelector("table")).toBeNull();
    expect(buttonByText(el, "Pull image").disabled).toBe(true);
    expect(buttonByText(el, "Prune unused").disabled).toBe(true);
    expect(ipc.calls).toEqual([]);
    el.remove();
  });

  it("loads_once_the_capability_arrives", async () => {
    const el = await mount([]);
    expect(ipc.calls).toEqual([]);
    el.capabilities = ["lifecycle", "images"];
    await settle(el);
    await settle(el);
    expect(ipc.calls).toContainEqual(["imageList"]);
    expect(el.shadowRoot?.querySelector(".banner")).toBeNull();
    el.remove();
  });
});

describe("images helpers", () => {
  it("formats_the_columns_like_the_sketch", () => {
    expect(lib.pulledAgo(NOW - 2 * DAY, NOW)).toBe("2d ago");
    expect(lib.pulledAgo(NOW - 7 * DAY, NOW)).toBe("1w ago");
    expect(lib.pulledAgo(NOW - 21 * DAY, NOW)).toBe("3w ago");
    expect(lib.pulledAgo(0, NOW)).toBe("—");
    expect(lib.usedByLabel(IMAGES[0])).toBe("1 sandbox");
    expect(lib.usedByLabel(IMAGES[2])).toBeNull();
    expect(lib.imageSummary([])).toBe("0 cached · 0 MB");
    expect(lib.validReference(" alpine ")).toBe(true);
    expect(lib.validReference("a b")).toBe(false);
  });

  // A config-less sandbox dir (a create in progress): usage is unknown, and
  // an unknown image is never offered for Prune unused.
  it("shows_unknown_usage_and_never_prunes_it", () => {
    const unknown = IMAGES.map((r) => ({ ...r, used_by_unknown: true }));
    expect(lib.usedByLabel(unknown[2])).toBe("unknown");
    expect(lib.usedByLabel(unknown[1])).toBe("2 sandboxes + unknown");
    expect(lib.unusedImages(IMAGES).map((r) => r.name)).toEqual(["ubuntu"]);
    expect(lib.unusedImages(unknown)).toEqual([]);
  });
});
