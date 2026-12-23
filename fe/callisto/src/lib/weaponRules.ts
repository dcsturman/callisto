/**
 * The weapon rules, as the server has them: what each weapon does in each
 * mount, the range bands, and the spinal mounts (High Guard pp. 28-36 and the
 * Core Rulebook's range table).
 *
 * `weaponRules.json` is generated from the tables in the server's
 * `rules_tables.rs`, whose `frontend_weapon_rules_are_current` test fails when
 * the file is out of date. To change a rule, change it there and run
 * `UPDATE_WEAPON_RULES=1 cargo test frontend_weapon_rules_are_current` from
 * `callisto/`.
 */
import type {WeaponMount} from "lib/weapon";
import RULES from "./weaponRules.json";

/** A range band, as the book names it. */
export type Band = keyof typeof RULES.rangeBands;

/** The bands, outermost last, as the server orders them. */
export const BANDS = Object.keys(RULES.rangeBands) as Band[];

/** Each band's outer edge in metres, or null for Distant, and its DM to an attack. */
export const RANGE_BAND_RULES: Record<Band, {metres: number | null; attackDm: number}> = RULES.rangeBands;

/**
 * Mirrors the Rust `MountClass`: a mount with the turret size erased, which is
 * the granularity the rules describe weapons at.
 */
export type MountClass = keyof typeof RULES.mountPower;

/** What the mount itself draws, whatever is in it (High Guard p. 28). */
export const MOUNT_POWER: Record<MountClass, number> = RULES.mountPower;

/** One weapon in one mount, mirroring the Rust `WeaponProfile`. */
export interface WeaponRule {
  /** Power for each gun, or for each multiple of a spinal. */
  power: number;
  tl: number;
  damageDice: number;
  /** What damage is multiplied by once armour is off it; 1 for none. */
  damageMultiple: number;
  /** The weapon's own DM to hit. */
  hitMod: number;
  /** The furthest band it reaches, or null for a launcher, which has no limit. */
  maxRange: Band | null;
  /** Objects launched per attack: a number, one per gun, or null for a gun. */
  salvo: number | "perGun" | null;
  /** Armour ignored before damage is reduced. */
  ap: number | "all";
  /** Percent off the damage per point of armour, for the spinals that work that way. */
  armourPercent: number;
  radiation: boolean;
  smart: boolean;
  ion: boolean;
  bombardment: boolean;
}

/** Every legal pairing of weapon and mount. A pairing not here is not sold. */
export const WEAPON_RULES = RULES.weapons as Record<string, Partial<Record<MountClass, WeaponRule>>>;

/** One row of the Spinal Mount Weapons table (High Guard p. 35). */
export interface SpinalSpec {
  tl: number;
  /** Tons a multiple at that TL. */
  baseTons: number;
  /** Power per multiple. */
  power: number;
  /** Damage dice per multiple. */
  dice: number;
  /** Millions of credits per multiple. */
  costMcr: number;
  maxTons: number;
}

export const SPINAL_SPECS: Record<string, SpinalSpec> = RULES.spinals;

/** Spinal Mounts Improvement: the percentage of its tons a spinal keeps at 0-3 TL above its own. */
export const SPINAL_IMPROVEMENT_TONS: number[] = RULES.spinalImprovementTons;

/** The mount class of a concrete mount, matching Rust's `From<&WeaponMount>`. */
export function mountClassOf(mount: WeaponMount): MountClass | null {
  if (mount === "FixedMount") {
    return "Fixed";
  }
  if (mount === "Barbette") {
    return "Barbette";
  }
  if (typeof mount === "string") {
    return null;
  }
  if ("Turret" in mount) {
    return "Turret";
  }
  if ("Bay" in mount) {
    return `${mount.Bay}Bay`;
  }
  if ("Battery" in mount) {
    return "Battery";
  }
  if ("Spinal" in mount) {
    return "Spinal";
  }
  return null;
}

/** The rules for a weapon in a mount, or null where the rules do not sell it there. */
export const weaponRule = (kind: string, mount: WeaponMount): WeaponRule | null => {
  const mountClass = mountClassOf(mount);
  return mountClass == null ? null : (WEAPON_RULES[kind]?.[mountClass] ?? null);
};
