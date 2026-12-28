/**
 * Mounts the pilot can fire from the helm, mirrored from the server
 * (`Ship::pilot_guns`): one single turret, or any number of fixed mounts
 * (Core Rulebook, Attack Step).
 */
import {Ship} from "lib/entities";
import {COMPUTER_STATION, PILOT_STATION} from "lib/carriers";
import {burnsWithin} from "lib/plan";
import {driveThrust} from "lib/power";
import type {ShipDesignTemplate} from "lib/shipDesignTemplates";
import {TURN_IN_SECONDS} from "lib/universal";
import {Weapon, weaponMounts} from "lib/weapon";
import type {Crew} from "components/controls/CrewBuilder";
import type {FireAction} from "components/controls/Actions";

export type PilotGuns = "Turret" | "Fixed";

/**
 * Whether the pilot does more than fire this round (`Ship::pilot_is_flying`):
 * burns, holds back Thrust to dodge, or assists the gunners.
 */
export const pilotIsFlying = (ship: Ship, design: ShipDesignTemplate | undefined, weapons: Weapon[]): boolean => {
  const working = (station: number) => (ship.bridge_stations?.[station] ?? "Working") === "Working";
  if (!working(PILOT_STATION)) {
    return false;
  }
  const thrust = design == null ? ship.current_maneuver : driveThrust(ship, design, weapons);
  const burning = working(COMPUTER_STATION) && thrust > 0 && burnsWithin(ship.plan ?? [], TURN_IN_SECONDS);
  const moving = !ship.pinned && (ship.dodge_thrust > 0 || burning);
  return moving || ship.assist_gunners;
};

/** The DM on the pilot's attack rolls: -2 while also flying. */
export const pilotFiringDm = (ship: Ship, design: ShipDesignTemplate | undefined, weapons: Weapon[]): number =>
  pilotIsFlying(ship, design, weapons) ? -2 : 0;

/** Whether anyone is assigned to mount `index`. */
export const hasGunner = (ship: Ship, index: number): boolean => index < (ship.crew?.gunnery?.length ?? 0);

/** How the pilot could fire `weapon`, or null if they cannot. */
export const pilotGuns = (ship: Ship, weapon: Weapon): PilotGuns | null => {
  const station = ship.bridge_stations?.[PILOT_STATION];
  return station != null && station !== "Working" ? null : pilotMount(weapon);
};

/** How a pilot could fire `weapon`, by its mount alone, or null if it needs a gunner. */
const pilotMount = (weapon: Weapon): PilotGuns | null => {
  if (weapon.mount === "FixedMount") {
    return "Fixed";
  }
  const turret = typeof weapon.mount === "object" && "Turret" in weapon.mount;
  return turret && weaponMounts(weapon) === 1 ? "Turret" : null;
};

/**
 * Whether the pilot is the only gunner a craft has (the server's
 * `seat_lone_pilot`): a design with a crew of one, carrying nothing but mounts
 * a pilot can fire.
 */
export const pilotIsGunner = (design: ShipDesignTemplate | undefined, weapons: Weapon[]): boolean =>
  design?.crew === 1 && weapons.every((weapon) => pilotMount(weapon) != null);

/** `crew` with the best gunner's skill as the pilot's own, and no separate gunners. */
export const mergeGunnersIntoPilot = (crew: Crew): Crew => ({
  ...crew,
  pilot_gunnery: Math.max(crew.pilot_gunnery ?? 0, ...crew.gunnery),
  gunnery: [],
});

/**
 * The gunnery skills aboard, for the crew line: one number for each gunner at
 * a mount, in mount order. The pilot's own is given when they have any, or
 * when a mount has no gunner and may be theirs to fire.
 */
export const gunnerySkills = (crew: Crew, mounts: number): string[] => {
  const gunners = crew.gunnery.slice(0, mounts);
  const pilot = crew.pilot_gunnery ?? 0;
  return [
    ...(pilot > 0 || gunners.length < mounts ? [`Pilot's gunnery - ${pilot}`] : []),
    `Gunners - ${gunners.join(", ") || "none"}`,
  ];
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

/** Who fires a mount, as the results log has it: their skill, and the DM a pilot takes. */
export interface Shooter {
  name: string;
  skill: number;
  dm: number;
}

/**
 * Who would fire mount `index`, in the server's order: the computer if the
 * queued order says so, then the mount's gunner, a Virtual Gunner, and the
 * pilot. Null when nobody would.
 */
export const shooterOf = (
  ship: Ship,
  design: ShipDesignTemplate | undefined,
  weapons: Weapon[],
  index: number,
  queued: Pick<FireAction, "weapon_id" | "computer_fired">[],
): Shooter | null => {
  const running = (kind: string) => ship.software_running?.find((software) => software.kind === kind)?.level;
  const byComputer = queued.some((action) => action.weapon_id === index && action.computer_fired);
  if (byComputer && (running("FireControl") ?? 0) > 0) {
    return {name: "Fire Control", skill: 0, dm: 0};
  }
  if (hasGunner(ship, index)) {
    return {name: "gunner", skill: ship.crew.gunnery[index], dm: 0};
  }
  const virtual = running("VirtualGunner");
  if (virtual != null) {
    return {name: "Virtual Gunner", skill: virtual, dm: 0};
  }
  return pilotFires(ship, weapons, index, queued) == null
    ? null
    : {
        name: "pilot's gunnery",
        skill: ship.crew?.pilot_gunnery ?? 0,
        dm: pilotFiringDm(ship, design, weapons),
      };
};
