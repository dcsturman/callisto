/**
 * Power arithmetic, kept apart from `entities.ts` because that module reaches
 * into the component tree and cannot be imported from a plain unit test.
 */
import {Weapon, spinalOf, weaponGuns, weaponToString} from "lib/weapon";
import {MOUNT_POWER, mountClassOf, weaponRule} from "lib/weaponRules";
import type {FeatureKind} from "generated/FeatureKind";
import type {PowerSystem} from "generated/PowerSystem";
import type {ScreenType} from "generated/ScreenType";
import type {ShipDesignTemplate} from "generated/ShipDesignTemplate";
import type {ShipFeature} from "generated/ShipFeature";

export type {FeatureKind, PowerSystem, ShipFeature};

/** The parts of a ship this module needs. */
export interface PoweredShip {
  current_power: number;
  /** Power an ion hit is currently suppressing; absent when none is. */
  ion_power_loss?: number;
  /**
   * What an overloaded plant is making, as a multiplier on its rating.
   * Absent while the plant is running normally.
   */
  temporary_power_multiplier?: number;
}

/**
 * Power the ship can actually use: what the plant is making, less any ion
 * suppression.
 *
 * Two things move it off `current_power`. An overloaded plant makes more --
 * the engineer's roll buys 10% for a few rounds -- and an ion hit takes from
 * what it makes. The server tracks ion damage apart from `current_power` so
 * that a repair cannot undo an ion hit, which means anything asking what a
 * ship can do now has to subtract it. This mirrors `Ship::available_power`,
 * and has to keep mirroring it: the board that disagreed with the server
 * would be worse than no board.
 */
export const availablePower = (ship: PoweredShip): number =>
  Math.max(
    0,
    Math.trunc(ship.current_power * (ship.temporary_power_multiplier ?? 1)) -
      (ship.ion_power_loss ?? 0)
  );

// --- The power budget -----------------------------------------------------
//
// Mirrors the server's `Ship::power_lines` (ship.rs), which in turn is High
// Guard pp. 16-33. What each weapon draws comes from the server's own table,
// through `weaponRules.ts`. The engineer's board reads from here, and the two
// have to agree: the server decides what a ship can actually do, and a board
// that disagreed with it would be worse than no board.

/**
 * A queued power switch in words, for the engineer who will make it:
 * "Power: sensors off", "Power: basic systems to half".
 */
export const powerOrderLabel = (system: PowerSystem, online: boolean): string => {
  if (system === "Basic") {
    return `Power: basic systems to ${online ? "full" : "half"}`;
  }
  const name =
    typeof system === "string"
      ? {Sensors: "sensors", Maneuver: "M-drive", Jump: "J-drive"}[system]
      : "Weapon" in system
        ? `weapon ${system.Weapon + 1}`
        : "Screens" in system
          ? screensName(system.Screens).toLowerCase()
          : `feature ${system.Feature + 1}`;
  return `Power: ${name} ${online ? "on" : "off"}`;
};

/** A stable key for a system, for React lists and lookups. */
export const powerSystemKey = (system: PowerSystem): string =>
  typeof system === "string"
    ? system
    : "Weapon" in system
      ? `weapon-${system.Weapon}`
      : "Screens" in system
        ? `screens-${system.Screens}`
        : `feature-${system.Feature}`;

/** One line of the budget. */
export interface PowerLine {
  system: PowerSystem;
  label: string;
  /** What it needs to run. */
  draw: number;
  /** What the plant is actually giving it. */
  received: number;
  online: boolean;
  /** True for the jump drive, which draws only as the ship jumps. */
  onDemand: boolean;
  /** False for basic systems, which can be turned down but not off. */
  switchable: boolean;
}

/**
 * Whether a system is running: switched on and fed.
 *
 * The drive runs on whatever it is given, at reduced Thrust. Everything else
 * needs its full draw -- a sensor suite at half power is not half a suite.
 */
export const isPowered = (line: PowerLine): boolean =>
  line.online && (line.system === "Maneuver" ? line.received > 0 : line.received >= line.draw);

/** Whether two system references are the same line. */
export const samePowerSystem = (a: PowerSystem, b: PowerSystem): boolean => {
  if (typeof a === "string" || typeof b === "string") {
    return a === b;
  }
  if ("Weapon" in a && "Weapon" in b) {
    return a.Weapon === b.Weapon;
  }
  if ("Screens" in a && "Screens" in b) {
    return a.Screens === b.Screens;
  }
  if ("Feature" in a && "Feature" in b) {
    return a.Feature === b.Feature;
  }
  return false;
};

/** What one screen of each kind draws (High Guard p. 41). */
const SCREEN_POWER: Record<ScreenType, number> = {Meson: 30, NuclearDamper: 20};

/** Every screen of a kind, as the power board names them. */
export const screensName = (kind: string): string =>
  kind === "NuclearDamper" ? "Nuclear dampers" : `${kind} screens`;

/** The share of a planetoid's tonnage it can use, in percent (High Guard p. 11). */
const USABLE_PERCENT: {[config: string]: number} = {Planetoid: 80, BufferedPlanetoid: 65};

/** Less 25% for each Energy Efficient advantage, to a quarter. */
const efficientPercent = (advantages: number | undefined): number =>
  100 - 25 * Math.min(advantages ?? 0, 3);

/** What a sensor suite draws (High Guard p. 23). */
const SENSOR_POWER: {[grade: string]: number} = {
  Basic: 0,
  Civilian: 1,
  Military: 2,
  Improved: 4,
  Advanced: 6,
};

/**
 * The share of its kind's Power a gun draws, in percent (High Guard p. 70):
 * less 25% for each Energy Efficient advantage, to a quarter, and 30% more for
 * each Energy Inefficient disadvantage.
 */
const gunPowerPercent = (modifiers: string[] | undefined): number => {
  const count = (wanted: string) => (modifiers ?? []).filter((m) => m === wanted).length;
  return efficientPercent(count("EnergyEfficient")) + 30 * count("EnergyInefficient");
};

/** What one mount draws with everything in it running. */
export const weaponMountPower = (weapon: Weapon): number => {
  const mountClass = mountClassOf(weapon.mount);
  const guns =
    weaponGuns(weapon).reduce(
      (total, gun) =>
        total + Math.floor(((weaponRule(gun.kind, weapon.mount)?.power ?? 0) * gunPowerPercent(gun.modifiers)) / 100),
      0,
    ) *
    (spinalOf(weapon.mount)?.multiple ?? 1);
  // A battery draws for every mount in it.
  return (guns + (mountClass == null ? 0 : MOUNT_POWER[mountClass])) * (weapon.count ?? 1);
};

/** The parts of a ship and its design the budget needs. */
export interface PowerBudgetShip extends PoweredShip {
  current_sensors: string;
  active_weapons: boolean[];
  /** Mounts of each battery knocked out by criticals, by weapon index. */
  mounts_down?: number[];
  offline?: PowerSystem[];
  basic_power_halved?: boolean;
}

/** The parts of a design the budget needs. */
export interface PowerBudgetDesign {
  displacement: number;
  maneuver: number;
  jump: number;
  features?: ShipFeature[];
  screens?: ScreenType[];
  /** Energy Efficient advantages on each kind of screen. */
  screen_energy_efficient?: ShipDesignTemplate["screen_energy_efficient"];
  /** Energy Efficient advantages on the manoeuvre drive. */
  drive_energy_efficient?: number;
  /** A planetoid hull, which can use only part of its tonnage. */
  hull_configuration?: string;
}

/** Whether a feature is a launch tube or recovery deck, fed ahead of the other features. */
const isFlightDeck = (feature: ShipFeature): boolean =>
  typeof feature.kind === "object" && ("LaunchTube" in feature.kind || "RecoveryDeck" in feature.kind);

/**
 * Every call on the plant, in the order the board shows them.
 *
 * `weapons` is the ship's own armament, which is what the server indexes by.
 */
export const powerLines = (ship: PowerBudgetShip, design: PowerBudgetDesign, weapons: Weapon[]): PowerLine[] => {
  const offline = ship.offline ?? [];
  const isOnline = (system: PowerSystem) =>
    !offline.some((off) => samePowerSystem(off, system));
  const hull = design.displacement;
  const per = Math.floor(hull / 10);
  // Basic systems run on the space the hull can use (High Guard pp. 11, 16).
  const usable = Math.floor((hull * (USABLE_PERCENT[design.hull_configuration ?? ""] ?? 100)) / 100);
  const basic = Math.floor(usable / 5);

  const lines: PowerLine[] = [
    {
      system: "Basic",
      label: ship.basic_power_halved ? "Basic systems (half)" : "Basic systems",
      draw: ship.basic_power_halved ? Math.floor(basic / 2) : basic,
      received: 0,
      online: true,
      onDemand: false,
      switchable: false,
    },
    {
      system: "Sensors",
      label: `Sensors (${ship.current_sensors})`,
      draw: SENSOR_POWER[ship.current_sensors] ?? 0,
      received: 0,
      online: isOnline("Sensors"),
      onDemand: false,
      switchable: true,
    },
  ];

  // A weapon on a Firmpoint -- every weapon on a hull under 100 tons --
  // draws 25% less, rounding up (High Guard p. 26), as on the server.
  const firmpoints = hull < 100;
  weapons.forEach((weapon, index) => {
    // A battery draws for the mounts it has left, as on the server.
    const mounts = weapon.count ?? 1;
    const live = ship.active_weapons[index] === false ? 0 : mounts - (ship.mounts_down?.[index] ?? 0);
    const full = (weaponMountPower(weapon) / mounts) * Math.max(1, live);
    const draw = firmpoints ? Math.ceil((full * 3) / 4) : full;
    if (draw === 0) {
      return;
    }
    lines.push({
      system: {Weapon: index},
      label: weaponToString(weapon),
      draw,
      received: 0,
      online: isOnline({Weapon: index}) && (ship.active_weapons[index] ?? true),
      onDemand: false,
      switchable: true,
    });
  });

  // Screens run with the guns, one line for each kind.
  for (const kind of Object.keys(SCREEN_POWER) as ScreenType[]) {
    const count = (design.screens ?? []).filter((screen) => screen === kind).length;
    if (count === 0) {
      continue;
    }
    const draw = Math.floor(
      (count * SCREEN_POWER[kind] * efficientPercent(design.screen_energy_efficient?.[kind])) / 100
    );
    lines.push({
      system: {Screens: kind},
      label: `${screensName(kind)} x${count}`,
      draw,
      received: 0,
      online: isOnline({Screens: kind}),
      onDemand: false,
      switchable: true,
    });
  }

  const featureLines = (flight: boolean) =>
    (design.features ?? []).forEach((feature, index) => {
      // A fitting with no draw is not a line on the power board.
      if ((feature.power ?? 0) === 0 || isFlightDeck(feature) !== flight) {
        return;
      }
      lines.push({
        system: {Feature: index},
        label: feature.name,
        draw: feature.power ?? 0,
        received: 0,
        online: isOnline({Feature: index}),
        onDemand: false,
        switchable: true,
      });
    });

  // Launch tubes and recovery decks are operational kit, like the guns, so
  // they are fed before the other features.
  featureLines(true);
  featureLines(false);

  // The drive comes last, because it is the one thing a partial share still
  // moves: everything ahead of it either runs or does not.
  lines.push({
    system: "Maneuver",
    label: `M-drive (thrust ${design.maneuver})`,
    // 10% of the hull per Thrust, rounded up, worked out whole: as
    // `ShipDesignTemplate::drive_power` in the backend.
    draw: Math.ceil((hull * design.maneuver * efficientPercent(design.drive_energy_efficient)) / 1000),
    received: 0,
    online: isOnline("Maneuver"),
    onDemand: false,
    switchable: true,
  });

  if (design.jump > 0) {
    lines.push({
      system: "Jump",
      label: `J-drive (jump ${design.jump})`,
      draw: per * design.jump,
      received: 0,
      online: isOnline("Jump"),
      onDemand: true,
      switchable: true,
    });
  }

  let remaining = availablePower(ship);
  for (const line of lines) {
    if (!line.online || line.onDemand) {
      continue;
    }
    if (line.system === "Maneuver") {
      line.received = Math.min(remaining, line.draw);
    } else if (remaining >= line.draw) {
      line.received = line.draw;
    }
    remaining -= line.received;
  }

  return lines;
};

/**
 * The mounts, by index into `weapons`, that the plant isn't feeding: switched
 * off, or starved. The server lets none of these fire or defend, and an
 * engineer's order to switch one on runs after the round's firing, so it is
 * out until next round. Mounts lost to criticals are left out.
 */
export const mountsWithoutPower = (
  ship: PowerBudgetShip,
  design: PowerBudgetDesign | undefined,
  weapons: Weapon[],
): number[] =>
  design == null
    ? []
    : powerLines(ship, design, weapons).flatMap((line) =>
        typeof line.system === "object" &&
        "Weapon" in line.system &&
        !isPowered(line) &&
        ship.active_weapons[line.system.Weapon] !== false
          ? [line.system.Weapon]
          : [],
      );

/** The Thrust the drive can give now, limited by damage and by the Power left for it. */
export const driveThrust = (
  ship: PowerBudgetShip & {current_maneuver: number},
  design: PowerBudgetDesign,
  weapons: Weapon[],
): number => {
  const received = powerLines(ship, design, weapons).find((line) => line.system === "Maneuver")?.received ?? 0;
  const perG = (design.displacement * efficientPercent(design.drive_energy_efficient)) / 1000;
  const powered = perG > 0 ? Math.floor(received / perG) : design.maneuver;
  return Math.min(powered, ship.current_maneuver);
};

/** What the pilot has to spend this round, and why it is less than the drive's own Thrust. */
export interface UsableThrust {
  /** G the ship can make, an engineer's overload included. */
  usable: number;
  /** Why the plant holds the drive back, or `null` when it doesn't. */
  shortage: string | null;
}

/** The Thrust a ship's pilot can use this round, as the server limits it. */
export const usableThrust = (
  ship: PowerBudgetShip & {current_maneuver: number; temporary_maneuver?: number},
  design: PowerBudgetDesign | undefined,
  weapons: Weapon[],
): UsableThrust => {
  const extra = ship.temporary_maneuver ?? 0;
  if (design == null) {
    return {usable: ship.current_maneuver + extra, shortage: null};
  }
  const thrust = driveThrust(ship, design, weapons);
  const usable = thrust + extra;
  if (thrust >= ship.current_maneuver) {
    return {usable, shortage: null};
  }
  const drive = powerLines(ship, design, weapons).find((line) => line.system === "Maneuver");
  return {
    usable,
    shortage:
      drive == null || !drive.online
        ? "the M-drive is switched off"
        : `the M-drive gets ${drive.received} of the ${drive.draw} Power it needs`,
  };
};

/**
 * Power left over once everything running has taken its share: what the jump
 * drive would have to come out of.
 */
export const powerSpare = (ship: PowerBudgetShip, lines: PowerLine[]): number =>
  availablePower(ship) -
  lines.filter((line) => !line.onDemand).reduce((total, line) => total + line.received, 0);

/** What everything running is drawing, leaving out the jump drive. */
export const powerDemand = (lines: PowerLine[]): number =>
  lines.filter((line) => line.online && !line.onDemand).reduce((total, line) => total + line.draw, 0);
