import {BANDS, RANGE_BAND_RULES} from "lib/weaponRules";

export const SCALE = 1e-6; // 1 unit = 1,000 km (1e6 m)
// Be sure TURN_IN_SECONDS and G match the constants in entity.rs
export const TURN_IN_SECONDS = 360;
export const G = 9.807;
export const DEFAULT_ACCEL_DURATION = 50000;
// Not to be confused with SCALE, POSITION_SCALE is the degree vector values for position should be scaled.
// i.e. rather than having users enter meters, they enter position in kilometers.  Thus a 1000.0 scale.
export const POSITION_SCALE = 1000.0;

/**
 * The bands with an outer edge, nearest first. Anything past the last one is
 * Distant, which has no circle to draw.
 */
export const RANGE_BAND_NAMES = BANDS.filter((band) => RANGE_BAND_RULES[band].metres != null);

/** The outer edge of each of {@link RANGE_BAND_NAMES}, in metres. */
export const RANGE_BANDS = BANDS.map((band) => RANGE_BAND_RULES[band].metres).filter(
  (metres): metres is number => metres != null,
);

export const SHIP_SYSTEMS = [
  "Sensors",
  "Powerplant",
  "Fuel",
  "Weapon",
  "Armor",
  "Hull",
  "Maneuver",
  "Cargo",
  "Jump",
  "Crew",
  "Bridge",
];
