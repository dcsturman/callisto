import {describe, expect, test} from "vitest";

import {attackingGuns} from "lib/gunnery";
import {shotTerms, smallCraftDm, targetSizeDm} from "lib/shotTerms";
import {Ship} from "lib/entities";
import {ShipDesignTemplate} from "lib/shipDesignTemplates";
import {Weapon, WeaponMount} from "lib/weapon";

const gunOf = (kind: string, mount: WeaponMount) => attackingGuns({kind, mount} as Weapon, 100_000)[0];

describe("a target's size", () => {
  test("small craft DMs change at 10, 25, 50 and 100 tons, as the server's do", () => {
    expect([1, 10, 11, 24, 25, 49, 50, 99, 100].map(smallCraftDm)).toEqual([-4, -4, -3, -3, -2, -2, -1, -1, 0]);
  });

  test("is weighed by bay guns, torpedoes and spinals, each in its own way", () => {
    const dms = (kind: string, mount: WeaponMount, tons: number[], still = false) =>
      tons.map((ton) => targetSizeDm(gunOf(kind, mount), mount, ton, still));
    expect(dms("Particle", {Bay: "Small"}, [100, 101, 2_000, 2_001])).toEqual([-4, -2, -2, 0]);
    expect(dms("Missile", {Bay: "Small"}, [100, 2_000])).toEqual([0, 0]);
    expect(dms("Torpedo", {Bay: "Small"}, [100, 1_999, 2_000])).toEqual([-2, -2, 0]);
    expect(dms("Pulse", {Turret: 1}, [16, 5_000])).toEqual([0, 0]);
    expect(dms("Particle", {Spinal: 1}, [1_999, 5_000, 10_000, 10_001])).toEqual([null, -8, -4, 0]);
    expect(dms("Particle", {Spinal: 1}, [1_999], true)).toEqual([-8]);
  });

  test("counts for nothing until the target's design has loaded", () => {
    const ship = (name: string) => ({name, sensor_locks: []}) as unknown as Ship;
    const terms = shotTerms(
      gunOf("Particle", {Spinal: 1}),
      {Spinal: 1},
      {ship: ship("Us"), design: {displacement: 100_000, tl: 15} as ShipDesignTemplate},
      {ship: ship("Them"), design: undefined},
      5_000_000,
    );
    expect(terms?.filter(([name]) => name === "target size" || name === "small craft")).toEqual([
      ["target size", 0],
      ["small craft", 0],
    ]);
  });
});
