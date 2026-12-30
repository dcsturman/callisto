import { describe, expect, it } from "vitest";
import { screenScale } from "./screenScale";

/** Height on the screen of a label of `fontSize`, once scaled. */
const drawn = (fontSize: number, distance: number, scale: number) =>
  (fontSize * scale * 900) / (2 * distance * Math.tan((75 * Math.PI) / 360));

describe("screenScale", () => {
  it("leaves a distant label alone", () => {
    expect(screenScale(0.7, 60, 75, 900, 14)).toBe(1);
  });

  it("holds a near label at the limit however close the camera comes", () => {
    [20, 5, 1, 0.1].forEach((distance) => {
      expect(drawn(0.7, distance, screenScale(0.7, distance, 75, 900, 14))).toBeCloseTo(14);
    });
  });

  it("does not jump where the limit starts to apply", () => {
    const edge = (0.7 * 900) / (14 * 2 * Math.tan((75 * Math.PI) / 360));
    expect(screenScale(0.7, edge * 0.999, 75, 900, 14)).toBeCloseTo(1, 2);
    expect(screenScale(0.7, edge * 1.001, 75, 900, 14)).toBe(1);
  });

  it("stays finite with the camera on top of the label", () => {
    expect(screenScale(0.7, 0, 75, 900, 14)).toBe(0);
  });
});
