import type {Entities} from "generated/Entities";
import type {PlanetVisualEffect as WirePlanetVisualEffect} from "generated/PlanetVisualEffect";
import type {ShipSystem as ShipSystemName} from "generated/ShipSystem";
import type {AiReport} from "generated/AiReport";
import type {AiStatus} from "generated/AiStatus";
import type {Controller} from "generated/Controller";
import type {Departure} from "generated/Departure";
import type {FlightDeck} from "generated/FlightDeck";
import type {FlightOp} from "generated/FlightOp";
import type {JumpSpeed} from "generated/JumpSpeed";
import type {MetaData} from "generated/MetaData";
import type {Missile} from "generated/Missile";
import type {OpeningView} from "generated/OpeningView";
import type {Planet} from "generated/Planet";
import type {ScenarioSide} from "generated/ScenarioSide";
import type {Ship} from "generated/Ship";
import type {StationStatus} from "generated/StationStatus";

export {availablePower} from "lib/power";
export type {Acceleration} from "lib/plan";
export type {
  AiReport,
  AiStatus,
  Controller,
  Departure,
  FlightDeck,
  FlightOp,
  JumpSpeed,
  MetaData,
  Missile,
  OpeningView,
  Planet,
  ScenarioSide,
  Ship,
  ShipSystemName,
  StationStatus,
};

/** The planet visual effects, by the names the frontend uses for them. */
export const PlanetVisualEffect = {
  PHONG_LIGHTING: "PhongLighting",
  NOISE_TEXTURE: "NoiseTexture",
  CONTINENTS: "Continents",
  STRIPED_BANDS: "StripedBands",
  ATMOSPHERE_RING: "AtmosphereRing",
  PLANETARY_RING: "PlanetaryRing",
  LATITUDE_COLOR: "LatitudeColor",
  ANIMATED_CLOUDS: "AnimatedClouds",
} as const satisfies Record<string, WirePlanetVisualEffect>;

export type PlanetVisualEffect = WirePlanetVisualEffect;

// Convert effect to its bit flag value
export function effectToBit(effect: PlanetVisualEffect): number {
  const bitMap: Record<PlanetVisualEffect, number> = {
    [PlanetVisualEffect.PHONG_LIGHTING]: 1 << 0,
    [PlanetVisualEffect.NOISE_TEXTURE]: 1 << 1,
    [PlanetVisualEffect.CONTINENTS]: 1 << 2,
    [PlanetVisualEffect.STRIPED_BANDS]: 1 << 3,
    [PlanetVisualEffect.ATMOSPHERE_RING]: 1 << 4,
    [PlanetVisualEffect.PLANETARY_RING]: 1 << 5,
    [PlanetVisualEffect.LATITUDE_COLOR]: 1 << 6,
    [PlanetVisualEffect.ANIMATED_CLOUDS]: 1 << 7,
  };
  return bitMap[effect];
}

// Convert a set of effects to a bitmask
export function effectsToBitmask(effects: PlanetVisualEffect[]): number {
  return effects.reduce((acc, effect) => acc | effectToBit(effect), 0);
}

// Check if an effect is enabled in a bitmask
export function hasEffect(
  bitmask: number,
  effect: PlanetVisualEffect,
): boolean {
  return (bitmask & effectToBit(effect)) !== 0;
}

export interface Entity {
  name: string;
  position: [number, number, number];
  velocity: [number, number, number];
}

/** The ship systems a critical hit can strike, numbered and named as the server's `ShipSystem`. */
export enum ShipSystem {
  Sensors = 0,
  Powerplant = 1,
  Fuel = 2,
  Weapon = 3,
  Armor = 4,
  Hull = 5,
  Maneuver = 6,
  Cargo = 7,
  Jump = 8,
  Crew = 9,
  Bridge = 10,
}

// What an engineer or the drones can fix in a fight: the equipment a repair
// gives back. House rule (FAQ.md): lost hull, armour, fuel and cargo stay lost,
// and hurt crew are a medic's work. Matches ShipSystem::repairable.
export const REPAIRABLE_SYSTEMS: readonly ShipSystem[] = [
  ShipSystem.Maneuver,
  ShipSystem.Powerplant,
  ShipSystem.Weapon,
  ShipSystem.Sensors,
  ShipSystem.Bridge,
  ShipSystem.Jump,
];

export const isRepairable = (system: ShipSystem): boolean => REPAIRABLE_SYSTEMS.includes(system);

/** Every ship system by the server's name for it, in the order `Ship.crit_level` lists them. */
export const SHIP_SYSTEMS: readonly ShipSystemName[] = Object.values(ShipSystem).filter(
  (name): name is ShipSystemName => typeof name === "string",
);

/** What a player sees each ship system called. */
export const SYSTEM_NAMES: Record<ShipSystem, string> = {
  [ShipSystem.Sensors]: "Sensors",
  [ShipSystem.Powerplant]: "Power Plant",
  [ShipSystem.Fuel]: "Fuel",
  [ShipSystem.Weapon]: "Weapon",
  [ShipSystem.Armor]: "Armor",
  [ShipSystem.Hull]: "Hull",
  [ShipSystem.Maneuver]: "Maneuver Drive",
  [ShipSystem.Cargo]: "Cargo",
  [ShipSystem.Jump]: "Jump Drive",
  [ShipSystem.Crew]: "Crew",
  [ShipSystem.Bridge]: "Bridge",
};

/** The server's name for a ship system. */
export const shipSystemToString = (system: ShipSystem): ShipSystemName =>
  ShipSystem[system] as ShipSystemName;

/** The ship system the server calls `name`, or null if there is none. */
export const stringToShipSystem = (name: string): ShipSystem | null => {
  const index = SHIP_SYSTEMS.findIndex((system) => system === name);
  return index === -1 ? null : index;
};

/** The world as the server sends it, less the queued actions, which go to their own slice. */
export type EntityList = Omit<Entities, "actions">;

export const defaultEntityList = (): EntityList => ({
  ships: [],
  planets: [],
  missiles: [],
  metadata: {name: "", description: "", owner: ""},
  filename: "",
  round: 1,
});

export const findShip = (entities: EntityList, name: string | null) => {
  if (name == null) {
    return null;
  }
  return entities.ships.find((ship) => ship.name === name) || null;
};

export const findPlanet = (entities: EntityList, name: string | null) => {
  if (name == null) {
    return null;
  }
  return entities.planets.find((planet) => planet.name === name) || null;
};

/** Bridge stations, in the server's order. */
export const BRIDGE_STATIONS = [
  "Comms",
  "Sensors",
  "Computer",
  "Astrogation",
  "Fire control",
  "Pilot",
] as const;

/**
 * The bridge stations that are out, as "Pilot disabled" or "Computer
 * destroyed". Empty when all are working.
 */
export const stationsDown = (ship: Ship): string[] =>
  (ship.bridge_stations ?? []).flatMap((status, index) => {
    if (status === "Working") return [];
    const state = status === "Destroyed" ? "destroyed" : "disabled";
    return [`${BRIDGE_STATIONS[index]} ${state}`];
  });
