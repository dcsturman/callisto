import {describe, expect, test} from "vitest";

import {attackingGuns, gunReaches, gunRule} from "lib/gunnery";
import {Gun, Weapon, WeaponModifier, WeaponType} from "lib/weapon";
import {BANDS, Band, RANGE_BAND_RULES, mountClassOf} from "lib/weaponRules";

const turret = (kind: string, count = 1): Weapon =>
  ({mount: {Turret: count}, guns: Array.from({length: count}, () => ({kind}))}) as unknown as Weapon;
const bay = (kind: string, size: string): Weapon =>
  ({mount: {Bay: size}, guns: [{kind}]}) as unknown as Weapon;
const barbette = (kind: string): Weapon => ({mount: "Barbette", guns: [{kind}]}) as unknown as Weapon;

/** Whether anything in the mount can attack at `band`. */
const reaches = (weapon: Weapon, band: Band, displacement: number | undefined): boolean =>
  attackingGuns(weapon, displacement).some((gun) => gunReaches(gun, band));

/** The reach of each weapon type in the mount, null for a launcher's. */
const reach = (weapon: Weapon, displacement: number | undefined): [string, Band | null][] =>
  attackingGuns(weapon, displacement).map(({kind, rule}) => [kind, rule.maxRange]);

/** The reach of a mount's only weapon type. */
const maxBand = (weapon: Weapon, displacement: number | undefined): Band | null =>
  reach(weapon, displacement)[0]?.[1] ?? null;

describe("what a mount can reach", () => {
  test("a beam laser dies past Medium, a pulse laser past Long", () => {
    expect(reaches(turret("Beam"), "Medium", 1_000)).toBe(true);
    expect(reaches(turret("Beam"), "Long", 1_000)).toBe(false);
    expect(reaches(turret("Pulse"), "Long", 1_000)).toBe(true);
    expect(reaches(turret("Pulse"), "Very Long", 1_000)).toBe(false);
  });

  test("a particle weapon reaches Very Long, a large bay no further than a barbette", () => {
    expect(reaches(barbette("Particle"), "Very Long", 1_000)).toBe(true);
    expect(reaches(barbette("Particle"), "Distant", 1_000)).toBe(false);
    // Distant in High Guard's table (p. 33); its FAQ (p. 1) makes it Very Long.
    expect(reaches(bay("Particle", "Large"), "Very Long", 1_000)).toBe(true);
    expect(reaches(bay("Particle", "Large"), "Distant", 1_000)).toBe(false);
  });

  test("a large ion bay reaches Long, the smaller ones only Medium", () => {
    expect(reaches(bay("Ion", "Large"), "Long", 1_000)).toBe(true);
    expect(reaches(bay("Ion", "Large"), "Very Long", 1_000)).toBe(false);
    expect(maxBand(bay("Ion", "Medium"), 1_000)).toBe("Medium");
    expect(maxBand(bay("Ion", "Small"), 1_000)).toBe("Medium");
  });

  test("a weapon the rules do not sell in a mount reaches nothing", () => {
    expect(reaches(bay("Beam", "Large"), "Short", 1_000)).toBe(false);
    expect(maxBand(bay("Beam", "Large"), 1_000)).toBeNull();
  });

  test("a launcher has no reach of its own: the salvo flies to the target", () => {
    expect(reaches(turret("Missile"), "Distant", 1_000)).toBe(true);
    expect(maxBand(turret("Missile"), 1_000)).toBeNull();
  });

  test("each type in a mixed turret has its own reach, and sand is not an attack", () => {
    const mixed = (...kinds: string[]) => ({mount: {Turret: 3}, guns: kinds.map((kind) => ({kind}))}) as Weapon;
    expect(reach(mixed("Sand", "Beam", "Beam"), 1_000)).toEqual([["Beam", "Medium"]]);
    expect(reach(mixed("Beam", "Beam", "Missile"), 1_000)).toEqual([
      ["Beam", "Medium"],
      ["Missile", null],
    ]);
    expect(reach(mixed("Sand", "Sand", "Sand"), 1_000)).toEqual([]);
  });

  test("guns of one type fire with the first one's upgrades", () => {
    const guns: Gun[] = [{kind: "Beam"}, {kind: "Pulse"}, {kind: "Pulse", modifiers: ["LongRange", "Accurate"]}];
    const [, pulse] = attackingGuns({mount: {Turret: 3}, guns}, 1_000);
    expect([pulse.rule.maxRange, pulse.rule.hitMod]).toEqual(["Long", 2]);
  });
});

describe("upgrades and small craft", () => {
  const upgraded = (kind: WeaponType, ...modifiers: WeaponModifier[]): Weapon => ({kind, mount: {Turret: 1}, modifiers});

  test("Long Range adds a band, to Very Long at most", () => {
    expect(maxBand(upgraded("Beam", "LongRange"), 1_000)).toBe("Long");
    expect(maxBand(upgraded("Pulse", "LongRange"), 1_000)).toBe("Very Long");
    expect(maxBand(upgraded("Particle", "LongRange"), 1_000)).toBe("Very Long");
    expect(maxBand(upgraded("Missile", "LongRange"), 1_000)).toBeNull();
  });

  test("a gun on a hull under 100 tons reaches Short, upgraded or not", () => {
    expect(maxBand(turret("Pulse"), 99)).toBe("Short");
    expect(maxBand(upgraded("Pulse", "LongRange"), 16)).toBe("Short");
    expect(reaches(turret("Pulse"), "Medium", 99)).toBe(false);
    expect(maxBand(turret("Pulse"), 100)).toBe("Long");
  });

  test("small craft launch at any range", () => {
    expect(reaches(turret("Missile"), "Distant", 16)).toBe(true);
  });

  test("no limit is guessed for a design not loaded yet", () => {
    expect(maxBand(turret("Pulse"), undefined)).toBe("Long");
  });

  test("Accurate and Inaccurate move the weapon's own DM", () => {
    const dm = (...modifiers: WeaponModifier[]) => gunRule({kind: "Pulse", modifiers}, {Turret: 1}, 1_000)?.hitMod;
    expect(dm()).toBe(2);
    expect(dm("Accurate")).toBe(3);
    expect(dm("Inaccurate")).toBe(1);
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
    expect(mountClassOf("Trebuchet" as never)).toBeNull();
  });
});
