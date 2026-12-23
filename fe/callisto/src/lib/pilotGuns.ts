/**
 * Mounts the pilot can fire from the helm, mirrored from the server
 * (`Ship::pilot_guns`): one single turret at DM-2, or any number of fixed
 * mounts with no DM (Core Rulebook, Attack Step).
 */
import {Ship} from "lib/entities";
import {PILOT_STATION} from "lib/carriers";
import {Weapon, weaponMounts} from "lib/weapon";
import type {FireAction} from "components/controls/Actions";

export type PilotGuns = "Turret" | "Fixed";

/** The DM on the pilot's attack rolls with each kind of mount. */
export const PILOT_FIRING_DM: Record<PilotGuns, number> = {Turret: -2, Fixed: 0};

/** Whether anyone is assigned to mount `index`. */
export const hasGunner = (ship: Ship, index: number): boolean => index < (ship.crew?.gunnery?.length ?? 0);

/** How the pilot could fire `weapon`, or null if they cannot. */
export const pilotGuns = (ship: Ship, weapon: Weapon): PilotGuns | null => {
  const station = ship.bridge_stations?.[PILOT_STATION];
  if (station != null && station !== "Working") {
    return null;
  }
  if (weapon.mount === "FixedMount") {
    return "Fixed";
  }
  const turret = typeof weapon.mount === "object" && "Turret" in weapon.mount;
  return turret && weaponMounts(weapon) === 1 ? "Turret" : null;
};

/**
 * How the pilot would fire mount `index`, given the fire orders already
 * queued, or null if it has a gunner or the pilot cannot get to it. The first
 * queued order that needs the pilot decides what else they can fire.
 */
export const pilotFires = (
  ship: Ship,
  weapons: Weapon[],
  index: number,
  queued: Pick<FireAction, "weapon_id" | "computer_fired">[],
): PilotGuns | null => {
  if (weapons[index] == null || hasGunner(ship, index)) {
    return null;
  }
  const guns = pilotGuns(ship, weapons[index]);
  const first = queued.find(
    (action) =>
      !action.computer_fired &&
      !hasGunner(ship, action.weapon_id) &&
      weapons[action.weapon_id] != null &&
      pilotGuns(ship, weapons[action.weapon_id]) != null,
  );
  if (guns == null || first == null || first.weapon_id === index) {
    return guns;
  }
  return guns === "Fixed" && pilotGuns(ship, weapons[first.weapon_id]) === "Fixed" ? guns : null;
};
