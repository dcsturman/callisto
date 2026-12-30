import { Crew, createCrew } from "components/controls/CrewBuilder";
import { Weapon } from "lib/weapon";
import { Team } from "lib/teams";
export { availablePower } from "lib/power";
import { PowerSystem } from "lib/power";
import { CollisionWarning, GravityReport } from "lib/gravity";
import { NextTurn } from "lib/nextTurn";
import {Software} from "lib/software";
import {Magazine} from "lib/magazine";
import type {Warhead} from "lib/warheads";

import {FlightPlan} from "lib/plan";

export type {Acceleration} from "lib/plan";

// Planet visual effects enum
export enum PlanetVisualEffect {
  PHONG_LIGHTING = "PhongLighting",
  NOISE_TEXTURE = "NoiseTexture",
  CONTINENTS = "Continents",
  STRIPED_BANDS = "StripedBands",
  ATMOSPHERE_RING = "AtmosphereRing",
  PLANETARY_RING = "PlanetaryRing",
  LATITUDE_COLOR = "LatitudeColor",
  ANIMATED_CLOUDS = "AnimatedClouds",
}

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

/** Who gives a ship its orders: people, or the AI service. */
export type Controller = "Human" | "AI";

/** Where the AI crewing a ship is in its round. Matches the Rust `AiStatus`. */
export type AiStatus = "Deciding" | "Ready" | "NoAnswer";

/** The AI's account of a ship's round, as its captain would give it. */
export interface AiReport {
  round: number;
  status: AiStatus;
  /** The side's standing plan. */
  plan?: string;
  /** Why this ship has the orders she has this round. */
  rationale?: string;
}

export interface Ship extends Entity {
  plan: FlightPlan;
  design: string;
  // Per-ship armament.  Absent means the ship uses its design's weapons, which
  // is what every ship built before this field existed does.  Read it through
  // `shipWeapons`, never directly.
  weapons?: Weapon[];
  current_hull: number;
  current_armor: number;
  current_power: number;
  /**
   * Power an ion hit is currently suppressing. Absent when none is.
   *
   * Tracked apart from `current_power` on the server so a repair cannot undo an
   * ion hit -- which means anything asking what the ship can actually do has to
   * subtract it. Use {@link availablePower} rather than `current_power`.
   */
  ion_power_loss?: number;
  /**
   * Bandwidth an ion hit is currently suppressing. Absent when none is.
   *
   * House rule: an ion hit spills a tenth of its damage into the computer.
   * Read the computer's capacity through {@link availableProcessing}.
   */
  ion_bandwidth_loss?: number;
  /** Rounds of ion suppression still to run. Absent when none is. */
  ion_rounds?: number;
  current_maneuver: number;
  current_jump: number;
  current_fuel: number;
  current_crew: number;
  /** The computer's Processing score, which Bandwidth is measured against. */
  current_computer: number;
  current_sensors: string;
  active_weapons: boolean[];
  dodge_thrust: number;
  /**
   * She spent no Thrust and took no evasive action in the last round flown,
   * which opens a ship under 2,000 tons to spinal fire (High Guard p. 34).
   * Absent when false.
   */
  held_still?: boolean;
  /**
   * The pilot has turned the flight computer's safeties off: it will fly a
   * course into a planet and will not take the helm to avoid one. Absent when
   * they are on.
   */
  safeties_off?: boolean;
  /** Where she rests when down on a planet: the planet, and where on it. */
  landed?: { body: string; at: [number, number, number] };
  assist_gunners: boolean;
  can_jump: boolean;
  sensor_locks: string[];
  /**
   * Ships this one currently detects.
   *
   * Directional: a contact here says nothing about whether that ship sees this
   * one. Absent means none, and nothing can be done to a ship that is not on
   * this list.
   */
  contacts?: string[];
  /**
   * Whether the ship runs active radar/lidar. Absent means yes.
   *
   * Omitted from the wire when true, so a ship running normally looks exactly
   * as it did before emissions existed.
   */
  active_sensors?: boolean;
  /**
   * Whether the ship is radiating on RF -- transponder, radio comms or both.
   * Absent means **no**: this defaults off, unlike active sensors.
   *
   * High Guard prints transponder and comms as one row at +6, the largest
   * modifier on the detection table. A scenario opts into that noise
   * deliberately rather than inheriting it.
   */
  transmitting?: boolean;
  /**
   * Whether the ship shares its sensor picture with its team. Absent means no.
   *
   * Sharing means broadcasting, so while this is on the server holds
   * {@link Ship.transmitting} on and the control for it is locked.
   */
  handoff_sensors?: boolean;
  /** Which side the ship is on. Absent means unaligned. */
  team?: Team;
  /** The squadron she flies in, within her team. */
  squadron?: string;
  /** Who gives the ship its orders. Absent means the people at its consoles. */
  controller?: Controller;
  /** Standing orders, in plain English. Absent means none. */
  orders?: string;
  /** Her team's fleet orders, as every ship of the team carries them. */
  fleet_orders?: string;
  /** Her squadron's orders, as every ship of it carries them. */
  squadron_orders?: string;
  /** What the ship's side is trying to do: the goal a trained commander is scored on. */
  goal?: "destroy" | "hold" | "raid" | "escape";
  /** Where a Hold ship holds: a body by name, or a point in metres. Absent:
   *  where its side started. */
  post?: string | [number, number, number];
  /** How close to the post, in km, counts as holding it. Absent: 25,000. */
  post_radius?: number;
  /** The AI's last report on this ship. Only an AI-crewed ship has one. */
  ai_report?: AiReport;
  /**
   * The craft aboard this carrier, whole: not on the plot, and nothing can
   * detect, target or order one until it is launched. Absent when none.
   */
  embarked?: Ship[];
  /** Launches and recoveries the carrier has under way. Absent when none. */
  flight_ops?: FlightOp[];
  /** The carrier a craft belongs to, kept after she launches. */
  carrier?: string;
  /**
   * The carrier a new ship starts aboard: the scenario file's marker, sent
   * by the Add Ship dialog on its way to the server and never read back
   * (a craft aboard comes back inside her carrier's `embarked`).
   */
  aboard?: string;
  /**
   * Held back by the referee, out of play until released. Only a referee is
   * ever sent such a ship, in `EntityList.reserves`.
   */
  reserve?: boolean;
  /** Whole rounds a craft has spent aboard since she came in; one rearms her. */
  rounds_aboard?: number;
  /**
   * Held still by a flight operation this round: no Thrust, no dodge, no
   * attacks (HG p. 61). Absent when free.
   */
  pinned?: boolean;
  /** What the carrier's deck can do this round. Absent on a ship with no berths. */
  flight_deck?: FlightDeck;
  crew: Crew;
  /**
   * Which sensor operator and which engineer are working this round, as
   * indices into the crew's lists. Absent means the first of them, which is
   * what a ship with one of each always uses.
   */
  sensor_operator?: number;
  engineer_on_duty?: number;
  /** Systems the engineer has powered down. Absent when everything is live. */
  offline?: PowerSystem[];
  /** Software aboard, which may differ from the design's. */
  software?: Software[];
  /** Which of it the computer is running. Bandwidth limits this. */
  software_running?: Software[];
  /**
   * Missiles, torpedoes and sandcaster canisters in stores: what is aboard
   * beyond what the mounts hold. A Reload refills a mount from here; a reset
   * restocks the ship.
   */
  magazine?: Magazine;
  /** What each mount holds ready to fire, index-aligned with its weapons. */
  loaded?: Magazine[];
  /**
   * Mounts of each weapon entry knocked out by a large-ship Weapons critical
   * (High Guard p. 27), index-aligned with its weapons: a battery of twelve
   * with three down fires nine. Absent while every mount is up.
   */
  mounts_down?: number[];
  /** Spare crew still in low berths, to be revived by the captain. Absent when none. */
  frozen_watch?: number;
  /**
   * Hull lost to Radiation weapons that shielding protects against, and to
   * mesons, which it does not (High Guard p. 31). Each wears the crew down.
   * Absent when none.
   */
  radiation_hull_lost?: number;
  meson_hull_lost?: number;
  /**
   * Switchable features to start running, by index into the design's list.
   *
   * Only ever set by the Add Ship dialog on its way to the server; a ship
   * coming back from the server reports its switches in `offline` instead.
   */
  features_on?: number[];
  /** Basic ship systems running at half, which the rules allow in a pinch. */
  basic_power_halved?: boolean;
  /** How many times each overload has been tried; each one past the first costs DM-2. */
  overload_drive_attempts?: number;
  overload_plant_attempts?: number;
  crit_level?: number[]; // Array of 11 numbers indexed by ShipSystem
  /**
   * Each bridge station's state, in the order of {@link BRIDGE_STATIONS}.
   * Absent while every station works. A disabled station carries the
   * end-of-round ticks it has left.
   */
  bridge_stations?: StationStatus[];
  repair_bonus?: number;
  last_repair_component?: string | null; // String representation of ShipSystem (e.g., "Sensors")
  temporary_maneuver?: number;
  temporary_power_multiplier?: number;
  engineer_action_taken?: boolean;
  leadership_points?: number;
  leadership_rolled?: boolean;
}

/** A craft going out of a carrier's berth or coming in to one. */
export interface FlightOp {
  craft: string;
  /** Through a tube (one round, nothing pinned), out of a berth, or in to one. */
  kind: "TubeLaunch" | "BerthLaunch" | "BerthRecovery";
  /** Rounds to go, counting this one. */
  rounds_left: number;
}

/** A carrier's flight deck this round, worked out by the server as the world is sent. */
export interface FlightDeck {
  berths: number;
  berths_free: number;
  /** Craft the powered tubes release a round; zero means berths, with the carrier pinned. */
  launch_per_round: number;
  /** Craft the powered decks take a round; zero means berths, both ships pinned, no check. */
  recover_per_round: number;
  /** The largest craft a powered tube takes, and a powered deck. */
  tube_tons: number;
  deck_tons: number;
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
export const SHIP_SYSTEMS: readonly string[] = Object.values(ShipSystem).filter(
  (name): name is string => typeof name === "string",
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
export const shipSystemToString = (system: ShipSystem): string => ShipSystem[system];

/** The ship system the server calls `name`, or null if there is none. */
export const stringToShipSystem = (name: string): ShipSystem | null => {
  const index = SHIP_SYSTEMS.indexOf(name);
  return index === -1 ? null : index;
};

// EngineerActionType is the queued engineer-slot's value type, mirroring the
// Rust ShipAction variants for OverloadDrive / OverloadPlant / Repair.
// Sent as part of ModifyActions; received as the `action` field on
const createShip = (
  name: string,
  position: [number, number, number],
  velocity: [number, number, number],
  plan: FlightPlan,
  design: string,
  current_hull: number,
  current_armor: number,
  current_power: number,
  current_maneuver: number,
  current_jump: number,
  current_fuel: number,
  current_crew: number,
  current_computer: number,
  current_sensors: string,
  active_weapons: boolean[],
  dodge_thrust: number,
  assist_gunners: boolean,
  can_jump: boolean,
  sensor_locks: string[],
) => {
  return {
    name,
    position,
    velocity,
    plan,
    design,
    current_hull,
    current_armor,
    current_power,
    current_maneuver,
    current_jump,
    current_fuel,
    current_crew,
    current_computer,
    current_sensors,
    active_weapons,
    dodge_thrust,
    assist_gunners,
    can_jump,
    sensor_locks,
    crew: createCrew(active_weapons.length),
  };
};

export const defaultShip = () => {
  return createShip(
    "New Ship",
    [0, 0, 0],
    [0, 0, 0],
    [[[0, 0, 0], 0]],
    "Buccaneer",
    0,
    0,
    0,
    0,
    0,
    0,
    0,
    0,
    "",
    [],
    0,
    false,
    false,
    [],
  );
};

export interface Missile extends Entity {
  acceleration: [number, number, number];
  /** The ship that launched it. */
  source: string;
  target: string;
  target_locked: boolean;
  target_sensor_lock: boolean;
  target_jump: boolean;
  target_destroyed: boolean;
  target_out_of_range: boolean;
  fuse: number;
  /** Rounds of thrust it has left; absent from an older server. */
  burns?: number;
  /** Missiles in this salvo. A launch from one mount flies as one object;
   *  absent when it is a lone missile. */
  count?: number;
  /** The mount that launched it, with only the guns that fired. */
  weapon?: Weapon;
  /** Its type; absent for a standard missile or torpedo. */
  warhead?: Warhead;
}

export const defaultMissile = () => {
  return {
    name: "New Missile",
    position: [0, 0, 0],
    velocity: [0, 0, 0],
    source: "",
    target: "",
    target_locked: false,
    target_sensor_lock: false,
    target_jump: false,
    target_destroyed: false,
    target_out_of_range: false,
    fuse: 0,
  };
};

export const createMissile = (
  name: string,
  position: [number, number, number],
  velocity: [number, number, number],
  acceleration: [number, number, number],
  target: string,
) => {
  return {
    name,
    position,
    velocity,
    acceleration,
    target,
    target_locked: false,
    target_sensor_lock: false,
    target_jump: false,
    target_destroyed: false,
    target_out_of_range: false,
    fuse: 0,
  };
};

export interface Planet extends Entity {
  color: string;
  primary: string | null;
  radius: number;
  mass: number;
  gravity_radius_2: number;
  gravity_radius_1: number;
  gravity_radius_05: number;
  gravity_radius_025: number;
  visual_effects: PlanetVisualEffect[]; // Array of visual effects to apply
}

export const defaultPlanet = () => {
  return {
    name: "New Planet",
    position: [0, 0, 0],
    velocity: [0, 0, 0],
    color: "yellow",
    primary: null,
    radius: 6.371e6,
    mass: 100,
    gravity_radius_2: 0,
    gravity_radius_1: 0,
    gravity_radius_05: 0,
    gravity_radius_025: 0,
    visual_effects: [],
  };
};

export const createPlanet = (
  name: string,
  position: [number, number, number],
  velocity: [number, number, number],
  color: string,
  primary: string | null,
  radius: number,
  mass: number,
  gravity_radius_2: number,
  gravity_radius_1: number,
  gravity_radius_05: number,
  gravity_radius_025: number,
  visual_effects: PlanetVisualEffect[] = [],
) => {
  return {
    name,
    position,
    velocity,
    color,
    primary,
    radius,
    mass,
    gravity_radius_2,
    gravity_radius_1,
    gravity_radius_05,
    gravity_radius_025,
    visual_effects,
  };
};

export interface MetaData {
  name: string;
  description: string;
  /** A template's sides and ships, sent with the scenario list for the
   *  new-game screen; absent elsewhere. */
  sides?: ScenarioSide[];
  /** How many rounds the scenario lasts, if it has a limit: a Hold side
   *  still at its post when they are up has won. */
  rounds?: number;
  /** How many of an Escape side's ships must jump out safely for it to have
   *  escaped; absent, more than two-thirds of them. */
  escape_needed?: number;
  /** Where the camera starts when the scenario is opened; absent, the default. */
  camera?: OpeningView;
}

/** A camera placement: position in metres, and the camera's quaternion [x, y, z, w]. */
export interface OpeningView {
  position: [number, number, number];
  quaternion: [number, number, number, number];
}

/** A ship that has jumped out of the scenario: got away, or misjumped. */
export interface Departure {
  name: string;
  team?: string;
  /** A successful jump. A misjump also leaves, but is no escape. */
  safe: boolean;
}

/** One side of a scenario template: its team (`Unaligned` for ships on
 *  none) and its ships, each with whether the file has the AI crew her. */
export interface ScenarioSide {
  team: string;
  ships: { name: string; ai: boolean }[];
}

export const createMetaData = (name: string, description: string) => {
  return {
    name,
    description,
  };
};

export interface EntityList {
  ships: Ship[];
  planets: Planet[];
  missiles: Missile[];
  metadata: MetaData;
  // Basename of the scenario file this list was loaded from (e.g.
  // "planetfun.json"). Empty for from-scratch builder sessions.
  filename: string;
  /** The round now being played, counting from 1. Absent from an older server. */
  round?: number;
  /** The ships that have jumped out, safely or not. Absent when none has. */
  departed?: Departure[];
  /** Ships the referee is holding back. Sent to the referee only; absent when none. */
  reserves?: Ship[];
  /**
   * What gravity is doing to each ship near a body, by her name. Worked out by
   * the server as it sends the world; absent when no ship feels a pull.
   */
  gravity?: Record<string, GravityReport>;
  /** Where each ship will be at the end of next turn, by her name, as the server flies it. */
  next_turn?: Record<string, NextTurn>;
  /** Each ship whose plan runs her into a body in the next few turns, by her name. */
  collisions?: Record<string, CollisionWarning>;
  /**
   * Each jump-capable ship's speed relative to the nearest star, and the DM
   * it puts on her jump check, by her name. Worked out by the server as it
   * sends the world; absent in a scenario with no star.
   */
  jump_speed?: Record<string, JumpSpeed>;
}

/** A ship's speed relative to the nearest star, and the jump DM it gives (house rule: speed spoils a jump). */
export interface JumpSpeed {
  star: string;
  /** In m/s. */
  speed: number;
  /** 0, or less. */
  dm: number;
}

export const defaultEntityList = () => {
  return {
    ships: [],
    planets: [],
    missiles: [],
    metadata: createMetaData("", ""),
    filename: "",
    round: 1,
  };
};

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

export type StationStatus = "Working" | "Destroyed" | { Disabled: number };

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
