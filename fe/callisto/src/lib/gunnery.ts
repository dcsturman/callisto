/**
 * What a gunner needs to know before pressing a button: how far a target is,
 * whether a given mount reaches it, and what the shot would roll at.
 *
 * Reads the server's own tables, through `weaponRules.ts`: the server decides
 * whether the shot lands, and a board that disagreed would be worse than none.
 */
import {Gun, Weapon, WeaponMount, weaponGuns} from "lib/weapon";
import {BANDS, Band, WeaponRule, weaponRule} from "lib/weaponRules";

/** Long Range adds a band, "to a maximum of Very Long" (High Guard p. 71). */
const oneBandFurther = (band: Band): Band =>
  BANDS[Math.min(BANDS.indexOf(band) + 1, BANDS.indexOf("Very Long"))];

/**
 * A gun's rules as this one is built and carried, or null where the rules do
 * not sell it in this mount. Mirrors the parts of the server's
 * `WeaponProfile::with_modifiers` and `on_hull` that reach and accuracy need.
 *
 * On a hull under 100 tons every weapon sits on a Firmpoint, where a gun
 * reaches Short whatever its upgrades and a launcher is not limited (High
 * Guard p. 26). `displacement` is undefined while the design is not known,
 * and then no such limit is applied.
 */
export const gunRule = (gun: Gun, mount: WeaponMount, displacement: number | undefined): WeaponRule | null => {
  const rule = weaponRule(gun.kind, mount);
  if (rule == null) {
    return null;
  }
  let {hitMod, maxRange} = rule;
  for (const modifier of gun.modifiers ?? []) {
    if (modifier === "Accurate") {
      hitMod += 1;
    } else if (modifier === "Inaccurate") {
      hitMod -= 1;
    } else if (modifier === "LongRange" && maxRange != null) {
      maxRange = oneBandFurther(maxRange);
    }
  }
  if (displacement != null && displacement < 100 && maxRange != null) {
    maxRange = "Short";
  }
  return {...rule, hitMod, maxRange};
};

/** The rules for each gun in this mount, leaving out any that is not sold in it. */
const gunRules = (weapon: Weapon, displacement: number | undefined): WeaponRule[] =>
  weaponGuns(weapon)
    .map((gun) => gunRule(gun, weapon.mount, displacement))
    .filter((rule): rule is WeaponRule => rule != null);

/** Whether this mount, on a hull of `displacement` tons, can shoot something at `band`. */
export const reaches = (weapon: Weapon, band: Band, displacement: number | undefined): boolean =>
  // A launcher has no reach of its own: the salvo flies to the target.
  gunRules(weapon, displacement).some(
    ({maxRange}) => maxRange == null || BANDS.indexOf(band) <= BANDS.indexOf(maxRange),
  );

/** The furthest band this mount reaches, for a summary line; null for no limit or no guns. */
export const maxBand = (weapon: Weapon, displacement: number | undefined): Band | null => {
  let furthest: Band | null = null;
  for (const {maxRange} of gunRules(weapon, displacement)) {
    if (maxRange == null) {
      // Unlimited beats anything else in the mount.
      return null;
    }
    if (furthest == null || BANDS.indexOf(maxRange) > BANDS.indexOf(furthest)) {
      furthest = maxRange;
    }
  }
  return furthest;
};
