import { beforeEach, describe, expect, it, vi } from "vitest";
import type { ImagePullEvent } from "../src/ipc/bindings/ImagePullEvent";
import type { ImageRow } from "../src/ipc/bindings/ImageRow";
import type { NsbDialog } from "@nanosandbox/ui/dialog";
import type { NsbTextField } from "@nanosandbox/ui/text-field";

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
  removeError: null as unknown,
  rows: [] as ImageRow[],
  /** Holds image_pull's answer (the handle) until resolved. */
  gate: null as Promise<void> | null
}));

vi.mock("../src/ipc/client", async (importOriginal) => {
  const real = await importOriginal<typeof import("../src/ipc/client")>();
  return {
    ...real,
    imageList: async () => {
      ipc.calls.push(["imageList"]);
      return ipc.rows;
    },
    imagePull: async (reference: string, onEvent: (ev: ImagePullEvent) => void) => {
      ipc.calls.push(["imagePull", reference]);
      if (ipc.gate) await ipc.gate;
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
const { noticeStore } = await import("../src/notices");

/** The latest notification as `title · detail`. */
function last(): string {
  const n = noticeStore.items[0];
  return n ? `${n.title} · ${n.detail ?? ""}` : "";
}

type Lit = HTMLElement & { updateComplete: Promise<boolean> };

async function settle(el: Lit): Promise<void> {
  await new Promise((r) => setTimeout(r, 0));
  await el.updateComplete;
}

const text = (el: Element) => (el.shadowRoot?.textContent ?? "").replace(/\s+/g, " ").trim();

async function mount(caps: string[] = ["lifecycle", "images"], rows: ImageRow[] = IMAGES) {
  ipc.rows = rows;
  ipc.calls = [];
  ipc.pulls = [];
  ipc.removeError = null;
  ipc.gate = null;
  const el = document.createElement("nsb-images");
  el.capabilities = caps;
  document.body.append(el);
  await settle(el);
  await settle(el);
  return el;
}

function kitButton(root: ParentNode | null | undefined, label: string): HTMLElement & { disabled: boolean } {
  const b = [...(root?.querySelectorAll<HTMLElement & { disabled: boolean }>("nsb-button") ?? [])].find((x) => x.textContent?.trim() === label);
  if (!b) throw new Error(`no nsb-button ${label}`);
  return b;
}

function iconButton(el: Element, label: string): HTMLElement & { disabled: boolean } {
  const b = el.shadowRoot?.querySelector<HTMLElement & { disabled: boolean }>(`nsb-icon-button[label="${label}"]`);
  if (!b) throw new Error(`no icon button ${label}`);
  return b;
}

const pullDialog = (el: Element) => el.shadowRoot?.querySelector<NsbDialog>("nsb-dialog.pull") ?? null;
const confirmDialog = (el: Element) => el.shadowRoot?.querySelector<NsbDialog>("nsb-dialog.confirm") ?? null;

async function typeReference(el: HTMLElement & { updateComplete: Promise<boolean> }, value: string): Promise<NsbTextField> {
  const field = pullDialog(el)?.querySelector<NsbTextField>("nsb-text-field");
  if (!field) throw new Error("no reference field");
  field.value = value;
  field.dispatchEvent(new CustomEvent("input", { detail: { value } }));
  await settle(el);
  return field;
}

describe("nsb-images with the images capability", () => {
  beforeEach(() => noticeStore.reset());
  it("renders_the_sketch_table_without_the_banner", async () => {
    const el = await mount();
    const head = [...(el.shadowRoot?.querySelectorAll("th") ?? [])].map((t) => t.textContent);
    // The first column is the bulk-delete checkbox.
    expect(head).toEqual(["", "Image", "Tag", "Size", "Used by", "Pulled", ""]);
    expect(el.shadowRoot?.querySelector(".sub")?.textContent).toBe("3 cached · 1.4 GB");
    const rows = [...(el.shadowRoot?.querySelectorAll("tbody tr") ?? [])].map((r) =>
      [...r.querySelectorAll("td")].slice(1, 6).map((td) => td.textContent?.trim())
    );
    expect(rows).toEqual([
      ["ghcr.io/nanosandboxai/claude", "latest", "1.2 GB", "1 sandbox", "2d ago"],
      ["node", "22-alpine", "142 MB", "2 sandboxes", "1w ago"],
      ["ubuntu", "24.04", "78 MB", "unused", "3w ago"]
    ]);
    expect(el.shadowRoot?.querySelector("tbody tr td b")).not.toBeNull();
    expect(el.shadowRoot?.querySelector("tbody tr td.mono")?.textContent).toBe("latest");
    expect(el.shadowRoot?.querySelector(".banner")).toBeNull();
    expect(el.shadowRoot?.querySelectorAll("tbody nsb-icon-button svg").length).toBe(6);
    // No inline form, ever.
    expect(el.shadowRoot?.querySelector("form")).toBeNull();
    expect(text(el)).not.toContain("Preview");
    el.remove();
  });

  it("says_how_to_fill_an_empty_cache", async () => {
    const el = await mount(["lifecycle", "images"], []);
    expect(text(el)).toContain("No cached images. Pull an image, or create a sandbox.");
    el.remove();
  });

  it("pull_image_opens_a_dialog_that_validates_the_reference", async () => {
    const el = await mount();
    expect(pullDialog(el)?.open).toBe(false);
    kitButton(el.shadowRoot, "Pull image").click();
    await settle(el);
    expect(pullDialog(el)?.open).toBe(true);
    const field = await typeReference(el, "bad ref");
    expect(field.error).toBe("An image reference has no spaces");
    expect(field.getAttribute("placeholder")).toBe("ghcr.io/org/image:tag");
    expect(field.hasAttribute("mono")).toBe(true);
    kitButton(pullDialog(el), "Pull").click();
    await settle(el);
    expect(ipc.calls.some((c) => c[0] === "imagePull")).toBe(false);
    await typeReference(el, "");
    await el.submitPull();
    await settle(el);
    expect(field.error).toBe("Type an image reference");
    expect(ipc.calls.some((c) => c[0] === "imagePull")).toBe(false);
    el.remove();
  });

  it("pull_shows_progress_in_the_dialog_then_closes_and_reloads", async () => {
    const el = await mount();
    el.openPull();
    await settle(el);
    await typeReference(el, "alpine:3.20");
    kitButton(pullDialog(el), "Pull").click();
    await vi.waitFor(() => expect(ipc.calls).toContainEqual(["imagePull", "alpine:3.20"]));
    ipc.pulls[0]({ kind: "Progress", layer: "l1", current: 5 * MIB, total: 10 * MIB, done: false });
    ipc.pulls[0]({ kind: "Progress", layer: "l2", current: 10 * MIB, total: 10 * MIB, done: true });
    await settle(el);
    const d = pullDialog(el);
    expect(d?.textContent?.replace(/\s+/g, " ")).toContain("Pulling alpine:3.20 · 1/2 layers · 15 MB / 20 MB");
    expect(d?.querySelector<HTMLElement & { value: number }>("nsb-progress")?.value).toBe(75);
    // A second Pull while one runs starts nothing.
    await el.submitPull();
    expect(ipc.calls.filter((c) => c[0] === "imagePull")).toHaveLength(1);
    expect(kitButton(el.shadowRoot, "Prune unused").disabled).toBe(true);

    ipc.calls = [];
    ipc.pulls[0]({ kind: "End", error: null, cancelled: false });
    await vi.waitFor(() => expect(ipc.calls).toContainEqual(["imageList"]));
    await settle(el);
    expect(pullDialog(el)?.open).toBe(false);
    expect(last()).toContain("Pulled alpine:3.20");
    el.remove();
  });

  it("blocks_a_second_pull_and_cancel_until_the_handle_arrives", async () => {
    const el = await mount();
    el.openPull();
    await settle(el);
    await typeReference(el, "alpine:3.20");
    let open = (): void => undefined;
    ipc.gate = new Promise<void>((r) => (open = r));
    const first = el.submitPull();
    await settle(el);
    expect(el.starting).toBe(true);
    await el.submitPull();
    expect(ipc.calls.filter((c) => c[0] === "imagePull")).toHaveLength(1);
    expect(kitButton(pullDialog(el), "Cancel pull").disabled).toBe(true);
    open();
    await first;
    await settle(el);
    expect(el.starting).toBe(false);
    expect(kitButton(pullDialog(el), "Cancel pull").disabled).toBe(false);
    kitButton(pullDialog(el), "Cancel pull").click();
    await vi.waitFor(() => expect(ipc.calls).toContainEqual(["imagePullCancel", 1]));
    el.remove();
  });

  it("closing_the_dialog_keeps_the_pull_running_on_the_page", async () => {
    const el = await mount();
    el.openPull();
    await settle(el);
    await typeReference(el, "node:22");
    await el.submitPull();
    await settle(el);
    kitButton(pullDialog(el), "Close").click();
    await settle(el);
    expect(el.pulling).toBe(false);
    expect(ipc.calls.some((c) => c[0] === "imagePullCancel")).toBe(false);
    ipc.pulls[0]({ kind: "Progress", layer: "l1", current: 1 * MIB, total: 4 * MIB, done: false });
    await settle(el);
    // node:22 is not in the table: a temporary row at the top shows the pull.
    const temp = el.shadowRoot?.querySelector("tbody tr.pulling-row");
    expect([...(temp?.querySelectorAll("td") ?? [])].slice(0, 5).map((td) => td.textContent?.trim())).toEqual(["", "node", "22", "—", "—"]);
    expect(temp?.querySelector(".rowpull .status")?.textContent).toBe("Pulling 1 / 4 MB");
    expect(temp?.querySelector<HTMLElement & { value: number }>("nsb-progress")?.value).toBe(25);
    // No page-level progress line any more.
    expect(el.shadowRoot?.querySelector(".pagehead + .note")).toBeNull();
    // Reopening shows the running pull.
    el.openPull();
    await settle(el);
    expect(pullDialog(el)?.textContent).toContain("Pulling node:22");
    el.pulling = false;
    ipc.pulls[0]({ kind: "End", error: null, cancelled: false });
    await vi.waitFor(() => expect(last()).toContain("Pulled node:22"));
    el.remove();
  });

  it("cancel_pull_hangs_up_and_leaving_the_page_cancels_too", async () => {
    const el = await mount();
    await el.startPull("alpine:3.20");
    await settle(el);
    expect(el.shadowRoot?.querySelector("tr.pulling-row")).not.toBeNull();
    iconButton(el, "Cancel pull").click();
    await vi.waitFor(() => expect(ipc.calls).toContainEqual(["imagePullCancel", 1]));
    ipc.pulls[0]({ kind: "End", error: null, cancelled: true });
    await vi.waitFor(() => expect(last()).toBe("Pull of alpine:3.20 cancelled · Nothing was kept."));
    await settle(el);
    expect(el.shadowRoot?.querySelector("tr.pulling-row")).toBeNull();
    expect(el.shadowRoot?.querySelectorAll("tbody tr").length).toBe(3);

    await el.startPull("node:22");
    el.remove();
    await vi.waitFor(() => expect(ipc.calls).toContainEqual(["imagePullCancel", 2]));
  });

  it("a_failed_pull_stays_in_the_open_dialog", async () => {
    const el = await mount();
    el.openPull();
    await settle(el);
    await typeReference(el, "nope:1");
    await el.submitPull();
    ipc.pulls[0]({ kind: "End", error: "manifest unknown", cancelled: false });
    await vi.waitFor(() => expect(pullDialog(el)?.querySelector('[role="alert"]')?.textContent).toBe("Pull of nope:1 failed: manifest unknown"));
    expect(pullDialog(el)?.open).toBe(true);
    // Not a notification as well.
    expect(noticeStore.items.some((n) => n.tone === "error")).toBe(false);
    el.remove();
  });

  it("a_failed_pull_with_the_dialog_closed_is_notified", async () => {
    const el = await mount();
    await el.startPull("nope:1");
    ipc.pulls[0]({ kind: "End", error: "manifest unknown", cancelled: false });
    await vi.waitFor(() => expect(noticeStore.items[0]).toMatchObject({ tone: "error", title: "Could not pull nope:1", detail: "Manifest unknown." }));
    el.remove();
  });

  it("a_pull_of_a_listed_image_shows_in_its_row", async () => {
    const el = await mount();
    // A short Docker Hub name matches the row's full reference.
    await el.startPull("node:22-alpine");
    await settle(el);
    const rows = [...(el.shadowRoot?.querySelectorAll("tbody tr") ?? [])];
    expect(rows).toHaveLength(3);
    expect(el.shadowRoot?.querySelector("tr.pulling-row")).toBeNull();
    const node = rows[1];
    expect(node.querySelector(".rowpull .status")?.textContent).toBe("Resolving");
    expect(node.querySelector<HTMLElement & { value: number | undefined }>("nsb-progress")?.value).toBeUndefined();
    // Cancel pull replaces that row's Pull again / Remove; other rows keep theirs.
    expect(node.querySelector('nsb-icon-button[label="Cancel pull"]')).not.toBeNull();
    expect(node.querySelector('nsb-icon-button[label^="Remove"]')).toBeNull();
    expect(rows[0].querySelector('nsb-icon-button[label^="Remove"]')).not.toBeNull();
    expect(rows[0].querySelector(".rowpull")).toBeNull();
    ipc.pulls[0]({ kind: "Progress", layer: "l1", current: 45 * MIB, total: 120 * MIB, done: false });
    await settle(el);
    expect(node.querySelector(".rowpull .status")?.textContent).toBe("Pulling 45 / 120 MB");
    expect(node.querySelector<HTMLElement & { value: number }>("nsb-progress")?.value).toBe(38);
    ipc.pulls[0]({ kind: "Progress", layer: "l1", current: 120 * MIB, total: 120 * MIB, done: true });
    await settle(el);
    expect(node.querySelector(".rowpull .status")?.textContent).toBe("Extracting");
    ipc.calls = [];
    ipc.pulls[0]({ kind: "End", error: null, cancelled: false });
    await vi.waitFor(() => expect(ipc.calls).toContainEqual(["imageList"]));
    await settle(el);
    expect(el.shadowRoot?.querySelector(".rowpull")).toBeNull();
    expect(last()).toContain("Pulled node:22-alpine");
    el.remove();
  });

  it("a_new_reference_becomes_a_real_row_on_success", async () => {
    const el = await mount();
    await el.startPull("alpine:3.20");
    await settle(el);
    expect(el.shadowRoot?.querySelector("tbody tr")?.classList.contains("pulling-row")).toBe(true);
    ipc.rows = [image("alpine", "3.20", 8 * MIB, [], 0), ...IMAGES];
    ipc.pulls[0]({ kind: "End", error: null, cancelled: false });
    await vi.waitFor(() => expect(last()).toContain("Pulled alpine:3.20"));
    await settle(el);
    expect(el.shadowRoot?.querySelector("tr.pulling-row")).toBeNull();
    const first = el.shadowRoot?.querySelector("tbody tr");
    expect(first?.querySelector("td b")?.textContent).toBe("alpine");
    expect(first?.querySelector('nsb-icon-button[label="Remove docker.io/library/alpine:3.20"]')).not.toBeNull();
    el.remove();
  });

  it("a_failed_new_pull_drops_its_row_and_notifies", async () => {
    const el = await mount();
    await el.startPull("nope:1");
    await settle(el);
    expect(el.shadowRoot?.querySelector("tr.pulling-row")).not.toBeNull();
    ipc.pulls[0]({ kind: "End", error: "manifest unknown", cancelled: false });
    await vi.waitFor(() => expect(noticeStore.items[0]?.tone).toBe("error"));
    await settle(el);
    expect(el.shadowRoot?.querySelector("tr.pulling-row")).toBeNull();
    el.remove();
  });

  it("an_empty_cache_shows_the_temporary_row_while_pulling", async () => {
    const el = await mount(["lifecycle", "images"], []);
    await el.startPull("alpine:3.20");
    await settle(el);
    expect(el.shadowRoot?.querySelector("tr.pulling-row td b")?.textContent).toBe("alpine");
    expect(text(el)).not.toContain("No cached images");
    el.remove();
  });

  it("repull_starts_a_pull_of_the_row", async () => {
    const el = await mount();
    iconButton(el, "Pull docker.io/library/node:22-alpine again").click();
    await vi.waitFor(() => expect(ipc.calls).toContainEqual(["imagePull", "docker.io/library/node:22-alpine"]));
    el.remove();
  });

  it("remove_confirms_in_a_danger_dialog_and_forces_only_when_used", async () => {
    const el = await mount();
    iconButton(el, "Remove docker.io/library/ubuntu:24.04").click();
    await settle(el);
    const d = confirmDialog(el);
    expect([d?.open, d?.heading, d?.tone]).toEqual([true, "Remove image ubuntu:24.04?", "danger"]);
    expect(ipc.calls.some((c) => c[0] === "imageRemove")).toBe(false);
    kitButton(d, "Remove").click();
    await vi.waitFor(() => expect(ipc.calls).toContainEqual(["imageRemove", "docker.io/library/ubuntu:24.04", false]));
    await settle(el);
    expect(d?.open).toBe(false);

    iconButton(el, "Remove docker.io/library/node:22-alpine").click();
    await settle(el);
    expect(d?.textContent).toContain("It is used by web, web-2");
    kitButton(d, "Remove anyway").click();
    await vi.waitFor(() => expect(ipc.calls).toContainEqual(["imageRemove", "docker.io/library/node:22-alpine", true]));
    el.remove();
  });

  it("an_in_use_conflict_stays_in_the_dialog", async () => {
    const el = await mount();
    ipc.removeError = { code: "Conflict", message: "image 'docker.io/library/node:22-alpine' is used by running sandbox(es): web" };
    iconButton(el, "Remove docker.io/library/node:22-alpine").click();
    await settle(el);
    await el.confirmed();
    await settle(el);
    expect(confirmDialog(el)?.open).toBe(true);
    expect(confirmDialog(el)?.querySelector('[role="alert"]')?.textContent).toContain("is used by running sandbox(es): web");
    el.remove();
  });

  it("prune_confirms_with_the_unused_images_then_reports", async () => {
    const el = await mount();
    kitButton(el.shadowRoot, "Prune unused").click();
    await settle(el);
    const d = confirmDialog(el);
    expect(d?.heading).toBe("Prune 1 unused image?");
    expect(d?.textContent).toContain("ubuntu:24.04 (78 MB)");
    expect(ipc.calls.some((c) => c[0] === "imagePrune")).toBe(false);
    kitButton(d, "Prune").click();
    await vi.waitFor(() => expect(ipc.calls).toContainEqual(["imagePrune"]));
    await settle(el);
    expect(last()).toBe("Removed 1 image · Freed 78 MB.");
    el.remove();
  });
});

describe("nsb-images without the images capability", () => {
  it("shows_the_preview_banner_and_calls_nothing", async () => {
    const el = await mount(["lifecycle", "volumes"]);
    const banner = el.shadowRoot?.querySelector(".banner");
    expect(banner?.textContent?.replace(/\s+/g, " ")).toContain("Preview — needs the images protocol capability");
    expect(el.shadowRoot?.querySelector("table")).toBeNull();
    expect(kitButton(el.shadowRoot, "Pull image").disabled).toBe(true);
    expect(kitButton(el.shadowRoot, "Prune unused").disabled).toBe(true);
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
    expect(lib.referenceError("")).toBe("Type an image reference");
    expect(lib.referenceError(" alpine:3.20 ")).toBe("");
  });

  it("normalises_references_like_the_runtime", () => {
    expect(lib.normalizeReference("alpine:3.19")).toBe("docker.io/library/alpine:3.19");
    expect(lib.normalizeReference("alpine")).toBe("docker.io/library/alpine:latest");
    expect(lib.normalizeReference("docker.io/library/alpine:3.19")).toBe("docker.io/library/alpine:3.19");
    expect(lib.normalizeReference("bitnami/redis:7")).toBe("docker.io/bitnami/redis:7");
    expect(lib.normalizeReference("ghcr.io/nanosandboxai/nanosandbox/claude")).toBe("ghcr.io/nanosandboxai/nanosandbox/claude:latest");
    expect(lib.normalizeReference("localhost:5050/test/image:v1")).toBe("localhost:5050/test/image:v1");
    expect(lib.normalizeReference("alpine@sha256:abc")).toBe("docker.io/library/alpine@sha256:abc");
    expect(lib.splitReference("alpine:3.19")).toEqual({ name: "alpine", tag: "3.19" });
    expect(lib.splitReference("bitnami/redis")).toEqual({ name: "bitnami/redis", tag: "latest" });
    expect(lib.splitReference("ghcr.io/a/b:1")).toEqual({ name: "ghcr.io/a/b", tag: "1" });
    expect(lib.splitReference("localhost:5000/x")).toEqual({ name: "localhost:5000/x", tag: "latest" });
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

describe("bulk delete", () => {
  it("skips_images_in_use_and_reports_once", async () => {
    const el = await mount();
    noticeStore.reset();
    const boxes = [...(el.shadowRoot?.querySelectorAll<HTMLElement & { label: string }>("nsb-checkbox") ?? [])];
    expect(boxes.map((b) => b.label)).toEqual(["Select all images", "Select ghcr.io/nanosandboxai/claude:latest", "Select node:22-alpine", "Select ubuntu:24.04"]);
    boxes[0]?.click();
    await settle(el);
    expect(el.picked).toHaveLength(3);
    kitButton(el.shadowRoot, "Delete").click();
    await settle(el);
    const d = confirmDialog(el);
    expect([d?.open, d?.heading, d?.tone]).toEqual([true, "Delete 1 image?", "danger"]);
    expect(d?.textContent).toContain("Removes ubuntu:24.04 and the layers no other image shares. Skipped: ghcr.io/nanosandboxai/claude:latest (used by claude-a) and node:22-alpine (used by web, web-2).");
    kitButton(d, "Delete").click();
    await vi.waitFor(() => expect(noticeStore.items[0]?.title).toBe("1 image removed, 2 skipped"));
    expect(ipc.calls.filter((c) => c[0] === "imageRemove")).toEqual([["imageRemove", "docker.io/library/ubuntu:24.04", false]]);
    expect(el.picked).toEqual([]);
    el.remove();
  });
});
