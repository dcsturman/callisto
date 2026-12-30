import { describe, expect, it } from "vitest";
import { ScreenLabel, separateLabels } from "./labelLayout";

const label = (x: number, y: number, width = 100): ScreenLabel => ({ x, y, width, above: 12, below: 4 });

/** The labels where they were moved to. */
const moved = (labels: ScreenLabel[], balls = [] as Parameters<typeof separateLabels>[1]) =>
  separateLabels(labels, balls).map(({ dx, dy }, i) => ({ ...labels[i], x: labels[i].x + dx, y: labels[i].y + dy }));

const overlap = (a: ScreenLabel, b: ScreenLabel) =>
  a.x < b.x + b.width && b.x < a.x + a.width && a.y - a.below < b.y + b.above && b.y - b.below < a.y + a.above;

const clashes = (labels: ScreenLabel[]) =>
  labels.flatMap((a, i) => labels.slice(i + 1).filter((b) => overlap(a, b))).length;

describe("separateLabels", () => {
  it("leaves names that do not overlap alone", () => {
    expect(separateLabels([label(0, 0), label(0, 32), label(200, 0)], [])).toEqual(
      [0, 1, 2].map(() => ({ dx: 0, dy: 0 })),
    );
  });

  it("keeps the first of two names in place and moves the second clear", () => {
    const placed = moved([label(0, 0), label(4, 0)]);
    expect(placed[0]).toEqual(label(0, 0));
    expect(clashes(placed)).toBe(0);
  });

  it("fits a second column of names between the rows of the first", () => {
    const rows = [0, 32, 64, 96];
    const placed = moved([...rows.map((y) => label(0, y)), ...rows.map((y) => label(3, y))]);
    expect(clashes(placed)).toBe(0);
    placed.slice(4).forEach((name, i) => expect(Math.abs(name.y - rows[i])).toBeLessThanOrEqual(16));
  });

  it("separates fifteen names in one place", () => {
    expect(clashes(moved(Array.from({ length: 15 }, () => label(0, 0))))).toBe(0);
  });

  it("moves a name out from behind balls touching its ship", () => {
    const balls = [{ x: 0, y: 4, radius: 27 }, { x: 32, y: 4, radius: 27 }, { x: 64, y: 4, radius: 27 }];
    expect(moved([label(33, 0)], balls)[0].x).toBeGreaterThan(64 + 27);
  });

  it("does not move a name past a ship that only its far end reaches", () => {
    expect(separateLabels([label(0, 0)], [{ x: 80, y: 4, radius: 10 }])).toEqual([{ dx: 0, dy: 0 }]);
  });

  it("leaves a name with no room where it is", () => {
    const result = separateLabels(Array.from({ length: 60 }, () => label(0, 0)), []);
    expect(result[59]).toEqual({ dx: 0, dy: 0 });
  });
});
