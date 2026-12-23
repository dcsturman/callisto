import {describe, expect, test} from "vitest";

import {maxBand, reaches} from "lib/gunnery";
import {Weapon} from "lib/weapon";
import {BANDS, Band, RANGE_BAND_RULES, mountClassOf} from "lib/weaponRules";

const turret = (kind: string, count = 1): Weapon =>
  ({mount: {Turret: count}, guns: Array.from({length: count}, () => ({kind}))}) as unknown as Weapon;
const bay = (kind: string, size: string): Weapon =>
  ({mount: {Bay: size}, guns: [{kind}]}) as unknown as Weapon;
const barbette = (kind: string): Weapon => ({mount: "Barbette", guns: [{kind}]}) as unknown as Weapon;

describe("what a mount can reach", () => {
  test("a beam laser dies past Medium, a pulse laser past Long", () => {
    expect(reaches(turret("Beam"), "Medium")).toBe(true);
    expect(reaches(turret("Beam"), "Long")).toBe(false);
    expect(reaches(turret("Pulse"), "Long")).toBe(true);
    expect(reaches(turret("Pulse"), "Very Long")).toBe(false);
  });

  test("a particle weapon reaches Very Long, a large bay no further than a barbette", () => {
    expect(reaches(barbette("Particle"), "Very Long")).toBe(true);
    expect(reaches(barbette("Particle"), "Distant")).toBe(false);
    // Distant in High Guard's table (p. 33); its FAQ (p. 1) makes it Very Long.
    expect(reaches(bay("Particle", "Large"), "Very Long")).toBe(true);
    expect(reaches(bay("Particle", "Large"), "Distant")).toBe(false);
  });

  test("a large ion bay reaches Long, the smaller ones only Medium", () => {
    expect(reaches(bay("Ion", "Large"), "Long")).toBe(true);
    expect(reaches(bay("Ion", "Large"), "Very Long")).toBe(false);
    expect(maxBand(bay("Ion", "Medium"))).toBe("Medium");
    expect(maxBand(bay("Ion", "Small"))).toBe("Medium");
  });

  test("a weapon the rules do not sell in a mount reaches nothing", () => {
    expect(reaches(bay("Beam", "Large"), "Short")).toBe(false);
    expect(maxBand(bay("Beam", "Large"))).toBeNull();
  });

  test("a launcher has no reach of its own: the salvo flies to the target", () => {
    expect(reaches(turret("Missile"), "Distant")).toBe(true);
    expect(maxBand(turret("Missile"))).toBeNull();
  });

  test("a mixed turret reaches as far as its longest gun", () => {
    const mixed = {mount: {Turret: 3}, guns: [{kind: "Beam"}, {kind: "Pulse"}, {kind: "Sand"}]} as unknown as Weapon;
    expect(maxBand(mixed)).toBe("Long");
    expect(reaches(mixed, "Long")).toBe(true);
  });
});

describe("range modifiers", () => {
  test("match the book's table", () => {
    const expected: [Band, number][] = [
      ["Short", 1],
      ["Medium", 0],
      ["Long", -2],
      ["Very Long", -4],
      ["Distant", -6],
    ];
    expect(BANDS.map((band) => [band, RANGE_BAND_RULES[band].attackDm])).toEqual(expected);
  });
});

describe("mount classes", () => {
  test("are the names the tables are keyed by", () => {
    expect(mountClassOf({Turret: 3})).toBe("Turret");
    expect(mountClassOf({Bay: "Medium"})).toBe("MediumBay");
    expect(mountClassOf("Barbette")).toBe("Barbette");
    expect(mountClassOf("FixedMount")).toBe("Fixed");
    expect(mountClassOf("Trebuchet")).toBeNull();
  });
});
