import { describe, expect, it } from "vitest";
import type { Planet } from "lib/entities";
import { starLight } from "lib/starLight";

function body(name: string, mass: number, position: [number, number, number], color = "!moon"): Planet {
  return {
    name,
    mass,
    position,
    color,
    velocity: [0, 0, 0],
    primary: null,
    radius: 1e6,
    gravity_radius_2: 0,
    gravity_radius_1: 0,
    gravity_radius_05: 0,
    gravity_radius_025: 0,
    visual_effects: [],
  };
}

describe("starLight", () => {
  it("sits at the heaviest star, in its colour", () => {
    const light = starLight([
      body("Corvus Crest", 1e30, [0, 0, 288e9], "#ffb36b"),
      body("Salif Primary", 3.978e30, [-1346e9, 0, 0], "#f4f6ff"),
      body("Salif", 2.5e24, [0, 0, 0]),
    ]);
    expect(light).toEqual({ position: [-1346e3, 0, 0], color: "#f4f6ff" });
  });

  it("falls back to Sol's light when there is no star", () => {
    expect(starLight([body("Olo", 1.2e27, [0, 0, 0], "!saturn")])).toEqual({
      position: [-148e3, 10, 10],
      color: "#fff7cd",
    });
  });

  it("keeps the default colour for a textured star", () => {
    expect(starLight([body("Sun", 1.989e30, [-149.6e9, 0, 0], "!sun")]).color).toBe("#fff7cd");
  });
});
