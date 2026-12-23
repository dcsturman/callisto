/**
 * Mounts the pilot can fire from the helm, mirrored from the server
 * (`Ship::pilot_guns`): one single turret, or any number of fixed mounts
 * (Core Rulebook, Attack Step).
 */
import {Ship} from "lib/entities";
import {COMPUTER_STATION, PILOT_STATION} from "lib/carriers";
import {burnsWithin} from "lib/plan";
import {TURN_IN_SECONDS} from "lib/universal";
import {Weapon, weaponMounts} from "lib/weapon";
import type {FireAction} from "components/controls/Actions";

export type PilotGuns = "Turret" | "Fixed";

/**
 * Whether the pilot does more than fire this round (`Ship::pilot_is_flying`):
 * burns, holds back Thrust to dodge, or assists the gunners.
 */
export const pilotIsFlying = (ship: Ship): boolean => {
  const working = (station: number) => (ship.bridge_stations?.[station] ?? "Working") === "Working";
  if (!working(PILOT_STATION)) {
    return false;
  }
  const moving =
    !ship.pinned &&
    (ship.dodge_thrust > 0 || (working(COMPUTER_STATION) && burnsWithin(ship.plan ?? [], TURN_IN_SECONDS)));
  return moving || ship.assist_gunners;
};

/** The DM on the pilot's attack rolls: -2 while also flying. */
export const pilotFiringDm = (ship: Ship): number => (pilotIsFlying(ship) ? -2 : 0);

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
