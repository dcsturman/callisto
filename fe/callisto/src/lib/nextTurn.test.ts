import { describe, expect, it } from "vitest";
import {
  BURN_COLOR,
  COAST_COLOR,
  IMPACT_COLOR,
  nextTurnSegments,
  PULL_COLOR,
} from "lib/nextTurn";

describe("nextTurnSegments", () => {
  it("draws coasting and the burn, and no pull where the drive holds the course", () => {
    const segments = nextTurnSegments({
      coast: [360_000, 0, 0],
      planned: [360_000, 500_000, 0],
      flown: [360_000, 500_000, 0],
    });
    expect(segments.map((s) => s.color)).toEqual([COAST_COLOR, BURN_COLOR]);
    expect(segments[1].start).toEqual([360_000, 0, 0]);
  });

  it("draws the fall when the drive cannot cancel the pull", () => {
    const segments = nextTurnSegments({
      coast: [0, 0, 0],
      planned: [0, 0, 0],
      flown: [-200_000, 0, 0],
    });
    expect(segments).toEqual([
      { start: [0, 0, 0], end: [-200_000, 0, 0], color: PULL_COLOR },
    ]);
  });

  it("draws a course that ends in a surface in the impact colour", () => {
    const segments = nextTurnSegments({
      coast: [0, 0, 0],
      planned: [0, 0, 0],
      flown: [-300_000, 0, 0],
      impact: "Earth",
    });
    expect(segments.at(-1)?.color).toBe(IMPACT_COLOR);
  });

  it("draws nothing for a ship at rest with no plan and no pull", () => {
    expect(
      nextTurnSegments({
        coast: [0, 0, 0],
        planned: [0, 0, 0],
        flown: [0, 0, 0],
      }),
    ).toEqual([]);
  });
});
