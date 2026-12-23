import {describe, expect, it} from "vitest";
import {Ship} from "lib/entities";
import {Weapon} from "lib/weapon";
import {pilotFires, pilotGuns} from "lib/pilotGuns";

const turret: Weapon = {kind: "Beam", mount: {Turret: 1}};
const fixed: Weapon = {kind: "Pulse", mount: "FixedMount"};
const ship = (gunnery: number[], pilotStation = "Working") =>
  ({
    crew: {pilot: 2, sensors: [], engineers: [], gunnery, leadership: 0},
    bridge_stations: new Array(6).fill(pilotStation),
  }) as unknown as Ship;

describe("the pilot's guns", () => {
  it("are single turrets and fixed mounts, with the pilot's station working", () => {
    expect(pilotGuns(ship([]), turret)).toBe("Turret");
    expect(pilotGuns(ship([]), fixed)).toBe("Fixed");
    expect(pilotGuns(ship([]), {...turret, count: 4})).toBeNull();
    expect(pilotGuns(ship([]), {kind: "Beam", mount: "Barbette"})).toBeNull();
    expect(pilotGuns(ship([], "Destroyed"), fixed)).toBeNull();
  });

  it("are left to a gunner who is at the mount", () => {
    expect(pilotFires(ship([1]), [turret, turret], 0, [])).toBeNull();
    expect(pilotFires(ship([1]), [turret, turret], 1, [])).toBe("Turret");
  });

  it("are one turret, or any number of fixed mounts", () => {
    const weapons = [turret, turret, fixed, fixed];
    const onTurret = [{weapon_id: 0}];
    expect(pilotFires(ship([]), weapons, 0, onTurret)).toBe("Turret");
    expect(pilotFires(ship([]), weapons, 1, onTurret)).toBeNull();
    expect(pilotFires(ship([]), weapons, 2, onTurret)).toBeNull();
    const onFixed = [{weapon_id: 2}];
    expect(pilotFires(ship([]), weapons, 3, onFixed)).toBe("Fixed");
    expect(pilotFires(ship([]), weapons, 0, onFixed)).toBeNull();
    // A mount the computer fires leaves the pilot free.
    expect(pilotFires(ship([]), weapons, 1, [{weapon_id: 0, computer_fired: true}])).toBe("Turret");
  });
});
