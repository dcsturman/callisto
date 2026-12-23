import {describe, expect, it} from "vitest";
import {Ship} from "lib/entities";
import {Weapon} from "lib/weapon";
import {pilotFires, pilotFiringDm, pilotGuns, shooterOf} from "lib/pilotGuns";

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

  it("take DM-2 only when the pilot also flies", () => {
    const dm = (changes: Partial<Ship>) =>
      pilotFiringDm({...ship([]), current_maneuver: 4, dodge_thrust: 0, assist_gunners: false, plan: [[[0, 0, 0], 0]], ...changes} as Ship, undefined, [turret]);
    expect(dm({})).toBe(0);
    expect(dm({dodge_thrust: 1})).toBe(-2);
    expect(dm({assist_gunners: true})).toBe(-2);
    expect(dm({plan: [[[2, 0, 0], 100]]})).toBe(-2);
    expect(dm({plan: [[[0, 0, 0], 360], [[2, 0, 0], 100]]})).toBe(0);
    expect(dm({plan: [[[2, 0, 0], 100]], pinned: true})).toBe(0);
    expect(dm({plan: [[[2, 0, 0], 100]], current_maneuver: 0})).toBe(0);
  });

  it("come after the computer, a gunner and a Virtual Gunner", () => {
    const who = (gunnery: number[], kinds: [string, number][], computer_fired?: boolean) => {
      const armed = {
        ...ship(gunnery),
        dodge_thrust: 1,
        software_running: kinds.map(([kind, level]) => ({kind, level})),
      } as Ship;
      return shooterOf(armed, undefined, [turret], 0, [{weapon_id: 0, computer_fired}]);
    };
    expect(who([], [])).toEqual({name: "pilot's gunnery", skill: 0, dm: -2});
    expect(who([3], [])).toEqual({name: "gunner", skill: 3, dm: 0});
    expect(who([], [["VirtualGunner", 2]])).toEqual({name: "Virtual Gunner", skill: 2, dm: 0});
    expect(who([3], [["FireControl", 1]], true)).toEqual({name: "Fire Control", skill: 0, dm: 0});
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
