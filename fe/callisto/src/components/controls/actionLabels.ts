/**
 * What the consoles call a queued action. The Actions list and the captain's
 * list of inspired tasks both use these, so the same order reads the same in
 * each.
 */
import { SYSTEM_NAMES, stringToShipSystem } from "lib/entities";
import { PowerSystem, screensName } from "lib/power";
import { Weapon, weaponToString } from "lib/weapon";
import { ActionType, BoostTarget, EngineerState, SensorAction, SensorState } from "components/controls/Actions";

/** What a sensor operator is doing, or `null` when they have no order. */
export function sensorLabel(sensor: SensorState): string | null {
  switch (sensor.action) {
    case SensorAction.None:
      return null;
    case SensorAction.JamMissiles:
      return "Jam Missiles";
    case SensorAction.SensorLock:
      return "Lock on " + sensor.target;
    case SensorAction.BreakSensorLock:
      return "Break Lock on " + sensor.target;
    case SensorAction.JamComms:
      return "Jam " + sensor.target;
  }
}

/**
 * A power order names what it is switching. A weapon is named by its mount in
 * `weapons`, the ship's own, which is how the rest of the console refers to it.
 */
function powerSystemLabel(system: PowerSystem, weapons: Weapon[]): string {
  if (typeof system === "string") {
    return system === "Maneuver" ? "the m-drive" : system === "Jump" ? "the j-drive" : system.toLowerCase();
  }
  if ("Feature" in system) {
    return `ship feature ${system.Feature + 1}`;
  }
  if ("Screens" in system) {
    return `the ${screensName(system.Screens).toLowerCase()}`;
  }
  const weapon = weapons[system.Weapon];
  return weapon == null ? `mount ${system.Weapon + 1}` : weaponToString(weapon);
}

/** What an engineer on a ship carrying `weapons` is doing, or `null` when they have no order. */
export function engineerLabel(action: EngineerState, weapons: Weapon[]): string | null {
  if (action == null) {
    return null;
  }
  switch (action.kind) {
    case "OverloadDrive":
      return "Overload Drive";
    case "OverloadPlant":
      return "Overload Plant";
    case "Repair": {
      const sys = stringToShipSystem(action.system);
      return "Repair " + (sys != null ? SYSTEM_NAMES[sys] : action.system);
    }
    case "Jump":
      return "Jump";
    case "SetPower":
      return `${action.online ? "Power up" : "Power down"} ${powerSystemLabel(action.system, weapons)}`;
  }
}

/**
 * The task a captain is inspiring, in a few words. The ship doing it is always
 * the captain's own, so it is never named: "Sensor on Fair Dealing" read as if
 * she were the target. `queued` is what that ship has ordered and `weapons` is
 * what she carries. Mounts are counted from 1, as the Gunner card counts them.
 */
export function boostLabel(
  boost: BoostTarget,
  queued: Partial<ActionType[string]> | undefined,
  weapons: Weapon[],
): string {
  switch (boost.kind) {
    case "Fire": {
      const target = queued?.fire?.find((fire) => fire.weapon_id === boost.weapon_id)?.target;
      return `Weapon #${boost.weapon_id + 1} firing${target ? ` at ${target}` : ""}`;
    }
    case "PointDefense":
      return `Weapon #${boost.weapon_id + 1} on point defence`;
    case "Sensor": {
      const sensor = queued?.sensors?.[boost.operator];
      return (sensor && sensorLabel(sensor)) ?? "Sensor operator";
    }
    case "Detection":
      return `Search for ${boost.target}`;
    case "Engineer":
      return engineerLabel(queued?.engineers?.[boost.engineer] ?? null, weapons) ?? "Engineer";
    case "Evade":
      return "Evade";
    case "AssistGunner":
      return "Assist Gunner";
  }
}
