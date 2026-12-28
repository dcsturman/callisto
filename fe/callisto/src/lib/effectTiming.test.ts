import {describe, expect, test} from "vitest";

import {BURST_MS, burstProgress, lookAlong} from "lib/effectTiming";

describe("lookAlong", () => {
  const from = {scale: 1, opacity: 1};
  const steps = [
    {scale: 3, opacity: 0.5, ms: 100},
    {scale: 4, opacity: 0, ms: 200},
  ];

  test("holds its first look until it begins", () => {
    expect(lookAlong(from, steps, -50)).toEqual(from);
    expect(lookAlong(from, steps, 0)).toEqual(from);
  });

  test("moves evenly through each step", () => {
    expect(lookAlong(from, steps, 50)).toEqual({scale: 2, opacity: 0.75});
    expect(lookAlong(from, steps, 100)).toEqual({scale: 3, opacity: 0.5});
    expect(lookAlong(from, steps, 200)).toEqual({scale: 3.5, opacity: 0.25});
  });

  test("holds its last look once it is over", () => {
    expect(lookAlong(from, steps, 5000)).toEqual({scale: 4, opacity: 0});
  });
});

describe("burstProgress", () => {
  test("swells from nothing to full size without going back", () => {
    expect(burstProgress(0)).toBe(0);
    let last = 0;
    for (let ms = 10; ms < BURST_MS; ms += 10) {
      const now = burstProgress(ms);
      expect(now).toBeGreaterThan(last);
      expect(now).toBeLessThan(1);
      last = now;
    }
    expect(burstProgress(BURST_MS)).toBe(1);
    // No jump at the end, where the curve gives way to the fixed value.
    expect(burstProgress(BURST_MS - 0.001)).toBeCloseTo(1, 5);
  });
});
