import { describe, expect, it } from "vitest";
import "../src/sparkline";
import { mount, part } from "./helpers";

describe("nsb-sparkline", () => {
  it("sparkline_draws_points_scaled_to_max", async () => {
    const el = await mount("nsb-sparkline", (s) => {
      s.values = [0, 50, 100];
      s.max = 100;
      s.label = "CPU";
    });
    const pts = part(el, "polyline").getAttribute("points")!.trim().split(/\s+/).map((p) => p.split(",").map(Number));
    expect(pts).toHaveLength(3);
    // x spreads left to right, y is inverted: 0 at the bottom, max at the top.
    expect(pts[0][0]).toBeLessThan(pts[1][0]);
    expect(pts[1][0]).toBeLessThan(pts[2][0]);
    expect(pts[0][1]).toBeGreaterThan(pts[1][1]);
    expect(pts[1][1]).toBeGreaterThan(pts[2][1]);
    // A larger max flattens the same data.
    el.max = 200;
    await el.updateComplete;
    const flat = part(el, "polyline").getAttribute("points")!.trim().split(/\s+/).map((p) => Number(p.split(",")[1]));
    expect(flat[2]).toBeGreaterThan(pts[2][1]);
    // Without max the largest value reaches the top.
    el.max = undefined;
    await el.updateComplete;
    const auto = part(el, "polyline").getAttribute("points")!.trim().split(/\s+/).map((p) => Number(p.split(",")[1]));
    expect(auto[2]).toBe(pts[2][1]);
  });

  it("sparkline_empty_is_a_baseline", async () => {
    for (const values of [[], [0, 0, 0]]) {
      const el = await mount("nsb-sparkline", (s) => (s.values = values));
      const ys = part(el, "polyline").getAttribute("points")!.trim().split(/\s+/).map((p) => Number(p.split(",")[1]));
      expect(ys.length).toBeGreaterThanOrEqual(2);
      expect(new Set(ys).size).toBe(1);
      expect(el.shadowRoot!.querySelector("path.fill")).toBeNull();
    }
  });

  it("sparkline_has_an_accessible_name", async () => {
    const el = await mount("nsb-sparkline", (s) => {
      s.values = [1, 2];
      s.label = "CPU, last 2 minutes";
    });
    const img = part(el, '[role="img"]');
    expect(img.getAttribute("aria-label")).toBe("CPU, last 2 minutes");
  });
});
