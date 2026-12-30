import {describe, expect, it} from "vitest";
import {Planet, Ship} from "lib/entities";
import {crossingPoint, escapingShip, formatDistance, isNearby, jumpLimits} from "./jumpLimits";

const body = (name: string, x: number, radius: number) => ({name, position: [x, 0, 0], radius}) as unknown as Planet;
const ship = (name: string, x: number, goal?: string) => ({name, position: [x, 0, 0], goal}) as unknown as Ship;

// The start of "Salif: Corsair at the Limit".
const PRIMARY = body("Salif Primary", -1.346e12, 1.185e10);
const MOON = body("Salif II", 9.58e11, 8e5);
const EXECUTOR: [number, number, number] = [1.02393467596e12, 0, 0];

describe("jumpLimits", () => {
  it("puts first the limit a ship is inside, not the body she is nearest", () => {
    const [first, second] = jumpLimits(EXECUTOR, [MOON, PRIMARY]);
    expect(first.planet.name).toBe("Salif Primary");
    expect(first.toGo).toBeCloseTo(65_324_040, -1);
    expect(isNearby(first)).toBe(true);
    expect(second.toGo).toBeLessThan(0);
    expect(isNearby(second)).toBe(false);
  });

  it("finds where she crosses it, straight out from the body", () => {
    const [first] = jumpLimits(EXECUTOR, [PRIMARY]);
    expect(crossingPoint(EXECUTOR, first)[0]).toBeCloseTo(1.024e12, -1);
  });

  it("gives a crossing even to a ship in the middle of the body", () => {
    const [first] = jumpLimits([0, 0, 0], [body("Rock", 0, 10)]);
    expect(crossingPoint([0, 0, 0], first)).toEqual([2000, 0, 0]);
  });

  it("has nothing to say with no bodies", () => {
    expect(jumpLimits(EXECUTOR, [])).toEqual([]);
  });
});

describe("escapingShip", () => {
  const rock = body("Rock", 0, 10);
  it("is the one nearest the way out, of those still inside", () => {
    const ships = [ship("Deep", 100, "escape"), ship("Near", 1900, "escape"), ship("Out", 2100, "escape"), ship("Hunter", 1950, "destroy")];
    expect(escapingShip(ships, [rock])?.name).toBe("Near");
  });

  it("is nobody when no one inside a limit is trying to escape", () => {
    expect(escapingShip([ship("Hunter", 100, "destroy"), ship("Out", 2100, "escape")], [rock])).toBeNull();
  });
});

describe("formatDistance", () => {
  it("turns to millions when the figures get long", () => {
    expect(formatDistance(65_324_040)).toBe("65,320 km");
    expect(formatDistance(1.0239e12)).toBe("1,023.9 million km");
  });
});
