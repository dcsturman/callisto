/**
 * The holographic hull: a ship showing everyone outside her side another name
 * and class. Mirrors `Ship::hologram_running` and `Ship::stealth` on the
 * server, which decides what each player is actually sent.
 */
import {Ship} from "lib/entities";
import {isPowered, powerLines, samePowerSystem} from "lib/power";
import {ShipDesignTemplate, ShipDesignTemplates, shipWeapons} from "lib/shipDesignTemplates";

/** The longest name a disguise may have; the server refuses a longer one. */
export const MAX_DISGUISE_NAME = 60;

/** What a ship's hologram is doing. `null` for a ship without one. */
export type HologramState = "off" | "starved" | "running" | null;

/** Whether a ship has a holographic hull, and whether it is running. */
export function hologramState(ship: Ship, templates: ShipDesignTemplates): HologramState {
  const design = templates[ship.design];
  const index = (design?.features ?? []).findIndex((feature) => feature.kind === "HolographicHull");
  if (design == null || index < 0) {
    return null;
  }
  const line = powerLines(ship, design, shipWeapons(ship, templates)).find((other) =>
    samePowerSystem(other.system, {Feature: index})
  );
  // One that draws nothing has no line on the power board, and always runs.
  if (line == null) {
    return "running";
  }
  return !line.online ? "off" : isPowered(line) ? "running" : "starved";
}

/** The stealth coating that is working: none while a hologram runs. */
export function workingStealth(ship: Ship, templates: ShipDesignTemplates): ShipDesignTemplate["stealth"] {
  return hologramState(ship, templates) === "running" ? undefined : templates[ship.design]?.stealth;
}
